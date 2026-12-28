//! Binary entrypoint for the Qwen Code Rust CLI.

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    qwen_cli::run().await
}
