fn main() -> std::process::ExitCode {
    ts4::tooling::run_cli(std::env::args_os().skip(1))
}
