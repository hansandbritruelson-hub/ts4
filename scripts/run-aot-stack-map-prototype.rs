use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let mut command = Command::new("cargo");
    command
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "run",
            "--quiet",
            "--bin",
            "aot-stack-map-registry-proto",
            "--",
        ])
        .args(std::env::args().skip(1));
    match command.status() {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
        Err(error) => {
            eprintln!("failed to run cargo prototype: {error}");
            ExitCode::from(1)
        }
    }
}
