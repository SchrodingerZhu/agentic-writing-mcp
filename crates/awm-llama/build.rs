//! With the `link` feature, generates bindings to `llama.h` and links
//! libllama. The headers are found through `LLAMA_CPP_INCLUDE` and the
//! library through `LLAMA_CPP_LIB`, or both through pkg-config when those are
//! unset.

fn main() {
    println!("cargo:rerun-if-env-changed=LLAMA_CPP_INCLUDE");
    println!("cargo:rerun-if-env-changed=LLAMA_CPP_LIB");
    #[cfg(feature = "link")]
    link::run();
}

#[cfg(feature = "link")]
mod link {
    use std::env;
    use std::path::PathBuf;

    pub fn run() {
        let (include, lib) = locate();
        let header = include.join("llama.h");
        println!("cargo:rerun-if-changed={}", header.display());
        println!("cargo:rustc-link-search=native={}", lib.display());
        println!("cargo:rustc-link-lib=dylib=llama");
        // `ggml_backend_load_all` lives in libggml.
        println!("cargo:rustc-link-lib=dylib=ggml");

        let bindings = bindgen::Builder::default()
            .header(header.display().to_string())
            .clang_arg(format!("-I{}", include.display()))
            .allowlist_function("llama_.*")
            .allowlist_function("ggml_backend_load_all")
            .allowlist_type("llama_.*")
            .allowlist_var("LLAMA_.*")
            .prepend_enum_name(false)
            .generate()
            .expect("cannot generate bindings to llama.h");
        let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
        bindings
            .write_to_file(out.join("bindings.rs"))
            .expect("cannot write the bindings");
    }

    fn locate() -> (PathBuf, PathBuf) {
        let include = env::var_os("LLAMA_CPP_INCLUDE").map(PathBuf::from);
        let lib = env::var_os("LLAMA_CPP_LIB").map(PathBuf::from);
        if let (Some(include), Some(lib)) = (include, lib) {
            return (include, lib);
        }
        let library = pkg_config::Config::new()
            .cargo_metadata(false)
            .probe("llama")
            .expect(
                "set LLAMA_CPP_INCLUDE and LLAMA_CPP_LIB, or make llama.pc visible to pkg-config",
            );
        let first = |paths: Vec<PathBuf>, what: &str| {
            paths
                .into_iter()
                .next()
                .unwrap_or_else(|| panic!("llama.pc names no {what} directory"))
        };
        (
            first(library.include_paths, "include"),
            first(library.link_paths, "library"),
        )
    }
}
