//! Writes the synthetic specification PDF that the tests use to a file.
//!
//! Usage: `cargo run -p awm-ste --example ste_fixture -- OUT.pdf`

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let Some(out) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: ste_fixture OUT.pdf");
        return ExitCode::FAILURE;
    };
    match std::fs::write(&out, awm_ste::extract::fixture::specification_pdf()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cannot write {}: {e}", out.display());
            ExitCode::FAILURE
        }
    }
}
