//! `bb-remote` executable: compatibility entry point for the multi-file install layout.
//!
//! The logic lives in the `bb_remote` library, which the single `bridge.exe` also links for its
//! hidden `__remote` role. New layouts never need this binary.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(bb_remote::run_cli(&args));
}
