//! Stand-ins for builds without llama.cpp. [`init`] always fails, so values
//! of [`Model`] and [`Context`] never exist.

use std::convert::Infallible;
use std::marker::PhantomData;
use std::path::Path;

use crate::{ContextParams, Error, Logits, ModelParams, Result, Token};

pub fn init() -> Result<()> {
    Err(Error::NotLinked)
}

#[derive(Debug)]
pub struct Model(Infallible);

impl Model {
    pub fn load(_path: &Path, _params: &ModelParams) -> Result<Self> {
        Err(Error::NotLinked)
    }

    pub fn n_vocab(&self) -> usize {
        match self.0 {}
    }

    pub fn description(&self) -> String {
        match self.0 {}
    }

    pub fn tokenize(&self, _text: &str, _add_special: bool) -> Result<Vec<Token>> {
        match self.0 {}
    }

    pub fn token_bytes(&self, _token: Token) -> Result<Vec<u8>> {
        match self.0 {}
    }
}

pub struct Context<'m>(Infallible, PhantomData<&'m Model>);

impl<'m> Context<'m> {
    pub fn new(model: &'m Model, _params: &ContextParams) -> Result<Self> {
        match model.0 {}
    }

    pub fn model(&self) -> &'m Model {
        match self.0 {}
    }

    pub fn n_batch(&self) -> usize {
        match self.0 {}
    }

    pub fn eval(&mut self, _tokens: &[Token]) -> Result<Logits> {
        match self.0 {}
    }

    pub fn decode(
        &mut self,
        _tokens: &[Token],
        _want_logits: impl FnMut(usize) -> bool,
    ) -> Result<()> {
        match self.0 {}
    }

    pub fn logits(&self, _index: usize) -> Result<&[f32]> {
        match self.0 {}
    }

    pub fn clear(&mut self) {
        match self.0 {}
    }
}
