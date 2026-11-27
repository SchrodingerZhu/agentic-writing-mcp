use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;
use std::ptr::NonNull;
use std::sync::Once;
use std::thread;

use crate::sys;
use crate::{ContextParams, Error, Logits, ModelParams, Result, Token};

/// Initializes the llama.cpp backends once per process and routes their log
/// to `tracing`. Every constructor calls it. Backends built as separate
/// libraries are loaded from `GGML_BACKEND_DIR` or the executable's
/// directory.
pub fn init() -> Result<()> {
    static INIT: Once = Once::new();
    // SAFETY: runs once per process; the callback is a plain function that
    // ignores its user data.
    INIT.call_once(|| unsafe {
        sys::llama_log_set(Some(log_callback), std::ptr::null_mut());
        sys::ggml_backend_load_all();
        sys::llama_backend_init();
    });
    Ok(())
}

unsafe extern "C" fn log_callback(
    level: sys::ggml_log_level,
    text: *const c_char,
    _user_data: *mut c_void,
) {
    if text.is_null() {
        return;
    }
    // SAFETY: llama.cpp passes a NUL-terminated string valid for this call.
    let text = unsafe { CStr::from_ptr(text) }.to_string_lossy();
    let text = text.trim_end();
    if text.is_empty() {
        return;
    }
    match level {
        sys::GGML_LOG_LEVEL_ERROR => tracing::error!(target: "llama.cpp", "{text}"),
        sys::GGML_LOG_LEVEL_WARN => tracing::warn!(target: "llama.cpp", "{text}"),
        sys::GGML_LOG_LEVEL_INFO => tracing::debug!(target: "llama.cpp", "{text}"),
        _ => tracing::trace!(target: "llama.cpp", "{text}"),
    }
}

/// A loaded model. It is safe to share between threads; each thread
/// evaluates through its own [`Context`].
#[derive(Debug)]
pub struct Model {
    raw: NonNull<sys::llama_model>,
    vocab: NonNull<sys::llama_vocab>,
}

// SAFETY: a loaded model is not mutated after loading; llama.cpp supports
// evaluating one model through several contexts on different threads.
unsafe impl Send for Model {}
unsafe impl Sync for Model {}

impl Model {
    #[tracing::instrument(skip(params))]
    pub fn load(path: &Path, params: &ModelParams) -> Result<Self> {
        init()?;
        let c_path = path
            .to_str()
            .and_then(|path| CString::new(path).ok())
            .ok_or_else(|| Error::Load(path.to_owned()))?;
        // SAFETY: returns a plain struct of defaults.
        let mut raw_params = unsafe { sys::llama_model_default_params() };
        raw_params.n_gpu_layers = i32::try_from(params.gpu_layers).unwrap_or(-1);
        raw_params.load_mode = if params.use_mmap {
            sys::LLAMA_LOAD_MODE_MMAP
        } else {
            sys::LLAMA_LOAD_MODE_NONE
        };
        // SAFETY: the path is NUL-terminated and outlives the call.
        let raw = unsafe { sys::llama_model_load_from_file(c_path.as_ptr(), raw_params) };
        let raw = NonNull::new(raw).ok_or_else(|| Error::Load(path.to_owned()))?;
        // SAFETY: the model is valid; its vocabulary lives as long as it.
        let vocab = unsafe { sys::llama_model_get_vocab(raw.as_ptr()) };
        let Some(vocab) = NonNull::new(vocab.cast_mut()) else {
            // SAFETY: the model was loaded above and is not used afterwards.
            unsafe { sys::llama_model_free(raw.as_ptr()) };
            return Err(Error::Load(path.to_owned()));
        };
        Ok(Self { raw, vocab })
    }

    /// Size of the vocabulary, the length of one row of logits.
    pub fn n_vocab(&self) -> usize {
        // SAFETY: the vocabulary is valid for the model's lifetime.
        let n = unsafe { sys::llama_vocab_n_tokens(self.vocab.as_ptr()) };
        usize::try_from(n).unwrap_or(0)
    }

    /// A short description of the model's architecture, size and type.
    pub fn description(&self) -> String {
        let mut buf = [0u8; 256];
        // SAFETY: the buffer is writable for its length; llama.cpp
        // NUL-terminates what it writes.
        let n =
            unsafe { sys::llama_model_desc(self.raw.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
        let len = usize::try_from(n).unwrap_or(0).min(buf.len() - 1);
        String::from_utf8_lossy(&buf[..len]).into_owned()
    }

    /// Tokenizes `text`, adding the model's special tokens, such as BOS, when
    /// `add_special` is set. Special-token text in `text`, such as
    /// `<|endoftext|>`, is tokenized as plain text.
    pub fn tokenize(&self, text: &str, add_special: bool) -> Result<Vec<Token>> {
        let text_len = i32::try_from(text.len()).map_err(|_| Error::TextTooLong(text.len()))?;
        let mut tokens: Vec<Token> = vec![0; text.len() + 2];
        loop {
            let capacity =
                i32::try_from(tokens.len()).map_err(|_| Error::TextTooLong(text.len()))?;
            // SAFETY: the text is valid for `text_len` bytes and the token
            // buffer for `capacity` entries.
            let n = unsafe {
                sys::llama_tokenize(
                    self.vocab.as_ptr(),
                    text.as_ptr().cast(),
                    text_len,
                    tokens.as_mut_ptr(),
                    capacity,
                    add_special,
                    false,
                )
            };
            match usize::try_from(n) {
                Ok(n) => {
                    tokens.truncate(n);
                    return Ok(tokens);
                }
                // A negative count is the number of tokens needed.
                Err(_) if n != i32::MIN && n.unsigned_abs() as usize > tokens.len() => {
                    tokens.resize(n.unsigned_abs() as usize, 0);
                }
                Err(_) => return Err(Error::Tokenize),
            }
        }
    }

    /// The bytes that `token` stands for. Control tokens stand for none.
    pub fn token_bytes(&self, token: Token) -> Result<Vec<u8>> {
        if !usize::try_from(token).is_ok_and(|t| t < self.n_vocab()) {
            return Err(Error::InvalidToken(token));
        }
        let mut buf = vec![0u8; 32];
        loop {
            let capacity = i32::try_from(buf.len()).map_err(|_| Error::InvalidToken(token))?;
            // SAFETY: the buffer is writable for `capacity` bytes.
            let n = unsafe {
                sys::llama_token_to_piece(
                    self.vocab.as_ptr(),
                    token,
                    buf.as_mut_ptr().cast(),
                    capacity,
                    0,
                    false,
                )
            };
            match usize::try_from(n) {
                Ok(n) => {
                    buf.truncate(n);
                    return Ok(buf);
                }
                Err(_) if n.unsigned_abs() as usize > buf.len() => {
                    buf.resize(n.unsigned_abs() as usize, 0);
                }
                Err(_) => return Err(Error::InvalidToken(token)),
            }
        }
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        // SAFETY: contexts borrow the model, so none outlives it.
        unsafe { sys::llama_model_free(self.raw.as_ptr()) };
    }
}

/// An evaluation context with its own KV cache, holding one sequence.
pub struct Context<'m> {
    raw: NonNull<sys::llama_context>,
    batch: sys::llama_batch,
    n_batch: usize,
    n_ctx: usize,
    n_vocab: usize,
    /// Positions held in the KV cache.
    n_past: usize,
    model: &'m Model,
}

// SAFETY: the context and its batch are owned exclusively and mutated only
// through `&mut self`; llama.cpp contexts may move between threads.
unsafe impl Send for Context<'_> {}

impl<'m> Context<'m> {
    pub fn new(model: &'m Model, params: &ContextParams) -> Result<Self> {
        init()?;
        let threads = params
            .threads
            .unwrap_or_else(|| thread::available_parallelism().map_or(1, |n| n.get() as u32));
        let threads = i32::try_from(threads.max(1)).unwrap_or(i32::MAX);
        // SAFETY: returns a plain struct of defaults.
        let mut raw_params = unsafe { sys::llama_context_default_params() };
        raw_params.n_ctx = params.n_ctx;
        raw_params.n_batch = params.n_batch;
        raw_params.n_ubatch = params.n_batch;
        raw_params.n_seq_max = 1;
        raw_params.n_threads = threads;
        raw_params.n_threads_batch = threads;
        raw_params.embeddings = false;
        raw_params.no_perf = true;
        // SAFETY: the model is valid and outlives the context.
        let raw = unsafe { sys::llama_init_from_model(model.raw.as_ptr(), raw_params) };
        let raw = NonNull::new(raw).ok_or(Error::ContextInit)?;
        // SAFETY: the context is valid.
        let (n_batch, n_ctx) = unsafe {
            (
                sys::llama_n_batch(raw.as_ptr()) as usize,
                sys::llama_n_ctx(raw.as_ptr()) as usize,
            )
        };
        let Ok(batch_len) = i32::try_from(n_batch) else {
            // SAFETY: the context was created above and is not used afterwards.
            unsafe { sys::llama_free(raw.as_ptr()) };
            return Err(Error::ContextInit);
        };
        // SAFETY: allocates arrays of `n_batch` entries with one sequence id
        // each; freed in `Drop`.
        let batch = unsafe { sys::llama_batch_init(batch_len, 0, 1) };
        Ok(Self {
            raw,
            batch,
            n_batch,
            n_ctx,
            n_vocab: model.n_vocab(),
            n_past: 0,
            model,
        })
    }

    pub fn model(&self) -> &'m Model {
        self.model
    }

    /// Maximum tokens per [`Context::decode`] call.
    pub fn n_batch(&self) -> usize {
        self.n_batch
    }

    /// Evaluates `tokens` after the tokens the context already holds, and
    /// returns the logits of every evaluated position.
    pub fn eval(&mut self, tokens: &[Token]) -> Result<Logits> {
        let mut data = Vec::with_capacity(tokens.len() * self.n_vocab);
        for chunk in tokens.chunks(self.n_batch.max(1)) {
            self.decode(chunk, |_| true)?;
            for i in 0..chunk.len() {
                data.extend_from_slice(self.logits(i)?);
            }
        }
        Ok(Logits {
            n_vocab: self.n_vocab,
            data,
        })
    }

    /// Evaluates at most [`Context::n_batch`] tokens after the tokens the
    /// context already holds. Logits are kept for each batch index `i` with
    /// `want_logits(i)` and can be read with [`Context::logits`] until the
    /// next call.
    pub fn decode(
        &mut self,
        tokens: &[Token],
        mut want_logits: impl FnMut(usize) -> bool,
    ) -> Result<()> {
        if tokens.len() > self.n_batch {
            return Err(Error::BatchTooLarge {
                len: tokens.len(),
                max: self.n_batch,
            });
        }
        if self.n_past + tokens.len() > self.n_ctx {
            return Err(Error::ContextFull);
        }
        for (i, &token) in tokens.iter().enumerate() {
            if !usize::try_from(token).is_ok_and(|t| t < self.n_vocab) {
                return Err(Error::InvalidToken(token));
            }
            // SAFETY: `llama_batch_init` allocated `n_batch` entries per
            // array, each with room for one sequence id, and `i < n_batch`.
            unsafe {
                *self.batch.token.add(i) = token;
                *self.batch.pos.add(i) = (self.n_past + i) as i32;
                *self.batch.n_seq_id.add(i) = 1;
                **self.batch.seq_id.add(i) = 0;
                *self.batch.logits.add(i) = i8::from(want_logits(i));
            }
        }
        self.batch.n_tokens = tokens.len() as i32;
        // SAFETY: the batch is filled for `n_tokens` entries.
        let code = unsafe { sys::llama_decode(self.raw.as_ptr(), self.batch) };
        match code {
            0 => {
                self.n_past += tokens.len();
                Ok(())
            }
            1 => Err(Error::ContextFull),
            code => {
                // Fatal errors may leave part of the batch in the cache.
                self.clear();
                Err(Error::Decode(code))
            }
        }
    }

    /// The logits at batch index `index` of the last [`Context::decode`].
    pub fn logits(&self, index: usize) -> Result<&[f32]> {
        if index >= usize::try_from(self.batch.n_tokens).unwrap_or(0) {
            return Err(Error::NoLogits(index));
        }
        // SAFETY: the index is within the last batch; a non-null result
        // points at `n_vocab` floats that stay valid until the next decode,
        // which needs `&mut self`.
        unsafe {
            let row = sys::llama_get_logits_ith(self.raw.as_ptr(), index as i32);
            if row.is_null() {
                return Err(Error::NoLogits(index));
            }
            Ok(std::slice::from_raw_parts(row, self.n_vocab))
        }
    }

    /// Forgets the evaluated tokens.
    pub fn clear(&mut self) {
        // SAFETY: the context is valid; its memory lives as long as it.
        unsafe { sys::llama_memory_clear(sys::llama_get_memory(self.raw.as_ptr()), true) };
        self.n_past = 0;
        self.batch.n_tokens = 0;
    }
}

impl Drop for Context<'_> {
    fn drop(&mut self) {
        // SAFETY: both were allocated in `new` and are not used afterwards.
        unsafe {
            sys::llama_batch_free(self.batch);
            sys::llama_free(self.raw.as_ptr());
        }
    }
}
