use std::fmt::Write as _;

use super::{host_compiler_target, host_target_display_triple, supported_compiler_targets};

pub(super) fn format_supported_targets_listing() -> String {
    let mut output = String::new();
    let host = host_compiler_target();
    let host_triple = host
        .map(|target| target.rust_triple().to_string())
        .unwrap_or_else(host_target_display_triple);
    let host_status = host
        .map(|target| {
            format!(
                "first-class; host events: {}; installed code: {}",
                target.host_event_backend(),
                target.installed_code_support().summary()
            )
        })
        .unwrap_or_else(|| "not in the first-class backend target matrix".to_string());

    writeln!(&mut output, "host target: {host_triple}")
        .expect("writing to a String should succeed");
    writeln!(&mut output, "  {host_status}").expect("writing to a String should succeed");
    writeln!(&mut output, "first-class backend targets:")
        .expect("writing to a String should succeed");
    for &target in supported_compiler_targets() {
        writeln!(
            &mut output,
            "  - {} [{}; installed code: {}]",
            target.rust_triple(),
            target.host_event_backend(),
            target.installed_code_support().summary()
        )
        .expect("writing to a String should succeed");
    }
    output
}

pub(super) fn print_main_help() {
    println!(
        "ts4 CLI\n\
         \n\
         Usage:\n\
           cargo run --bin ts4 -- <command> [options]\n\
         \n\
                  Commands:\n\
                      test     Parallel runtime test runner with exact-name, tag, and subfolder selection\n\
                      bench    Run named benchmark suites or --all benchmark wrappers\n\
                      build    Cargo build wrapper or compile a .ts/.js source file into a standalone host executable\n\
                      run      Run a cargo bin target or compile and execute a source file main()\n\
                      targets   List the first-class compiler/backend target matrix and host status\n\
                      tsconfig  Load and summarize a tsconfig.json / JSONC file with ts4 diagnostics\n\
                  \n\
                  Use `cargo run --bin ts4 -- <command> --help` for command-specific help."
    );
}

pub(super) fn print_test_help() {
    println!(
        "ts4 test\n\
         \n\
         Usage:\n\
           cargo run --bin ts4 -- test [--all] [--gc] [--vthread] [--tag TAG] [--subfolder PATH] [NAME ...]\n\
           cargo run --bin ts4 -- test [NAME ...] -- [libtest args]\n\
         \n\
         Behavior:\n\
           - without filters, runs the default fast suite\n\
           - --all adds extended suites such as stack-map stress and vThread sync fairness coverage\n\
           - NAME matches an exact suite id (for example gc_write_barrier) or an exact test name\n\
           - ambiguous exact test names can be disambiguated as SUITE::test_name\n\
         \n\
         Options:\n\
           --all                 run every registered suite instead of the default fast suite\n\
           --gc                  filter to suites tagged gc\n\
           --vthread             filter to suites tagged vthread\n\
           --tag TAG             require a suite tag\n\
           --subfolder PATH      filter by tests/ subfolder (for example gc or tests/gc)\n\
           --jobs N, -j N        compile with N cargo jobs before running test binaries\n\
           --list                print matched suites or exact test jobs without running them"
    );
}

pub(super) fn print_bench_help() {
    println!(
        "ts4 bench\n\
         \n\
         Usage:\n\
         cargo run --bin ts4 -- bench --list\n\
         cargo run --bin ts4 -- bench <benchmark>...\n\
         cargo run --bin ts4 -- bench --all\n\
         cargo run --bin ts4 -- bench <benchmark>... --save-baseline NAME [--baseline-dir DIR]\n\
         cargo run --bin ts4 -- bench <benchmark>... --baseline NAME [--fail-on-regression] [--max-regression-pct PCT]\n\
          \n\
          Options:\n\
          --list                list known benchmark suites\n\
          --all                 run every registered benchmark suite\n\
          --release             run wrappers in release mode\n\
          --save-baseline NAME  write structured benchmark reports under NAME\n\
          --baseline NAME       compare structured reports against baseline NAME\n\
          --baseline-dir DIR    override the baseline root (default: target/ts4-bench-baselines)\n\
          --fail-on-regression  exit non-zero when tracked metrics regress past the threshold\n\
          --max-regression-pct  regression threshold for --fail-on-regression (default: 5.0)"
    );
}

pub(super) fn print_build_help() {
    println!(
        "ts4 build\n\
         \n\
         Usage:\n\
           cargo run --bin ts4 -- build [--release] [--jobs N] [-- <extra cargo args>]\n\
                     cargo run --bin ts4 -- build <file.ts>\n\
                     ./ts4 build <file.ts>\n\
         \n\
         Behavior:\n\
                     - injects -j <available_parallelism> by default for cargo builds\n\
                     - forwards any additional cargo build arguments after option parsing\n\
                     - copies the built ts4 executable into the workspace root when cargo emits it\n\
                     - after one cargo build, you can invoke the copied workspace-root binary as `./ts4 ...`\n\
                    - if the single positional argument is a .ts/.js source path, lowers top-level named functions, nested local function declarations, plus top-level script statements through the native frontend and ts4-owned object pipeline, links a standalone host executable next to the source file, executes top-level script statements when present, otherwise falls back to a zero-argument top-level `main()`, and currently exports shims for builtin `console.log(<single-arg>)`, `Promise.all`, `VThread.run`, `Object`/`Reflect` prototype or data-descriptor helpers, `ArrayBuffer`, `DataView`, typed-array copy constructors from source arrays and typed-array views, plus generic named-property load/store/delete"
    );
}

pub(super) fn print_run_help() {
    println!(
        "ts4 run\n\
         \n\
         Usage:\n\
           cargo run --bin ts4 -- run [--release] <cargo-bin> [-- <program args>]\n\
                     cargo run --bin ts4 -- run <file.ts>\n\
         \n\
                 Behavior:\n\
                     - cargo-bin mode forwards to `cargo run --bin ...`\n\
                     - source-file mode compiles the file through the same native frontend and ts4-owned object pipeline as `ts4 build <file.ts>`\n\
                    - source-file mode executes top-level script statements when present and otherwise falls back to a zero-argument top-level `main()`\n\
                    - the supported lowering subset today is top-level named functions, nested local function declarations, top-level script statements, locals, if/return, exact same-file local calls (including recursive local helpers), numeric and boolean literals, integer binary operators, generic member/property load-store-delete lowering, builtin `console.log(<single-arg>)`, `Promise.all`, `VThread.run`, `Object`/`Reflect` prototype or data-descriptor helpers, `ArrayBuffer`, `DataView`, and typed-array copy constructors from source arrays and typed-array views\n\
                 Examples:\n\
                     cargo run --bin ts4 -- run arena-partition-bench\n\
                     cargo run --bin ts4 -- run demo.ts"
    );
}

pub(super) fn print_targets_help() {
    println!(
        "ts4 targets\n\
         \n\
         Usage:\n\
           cargo run --bin ts4 -- targets\n\
         \n\
         Behavior:\n\
            - prints the current host target classification\n\
            - lists the first-class ts4 backend target triples\n\
            - shows which targets already have raw installed-code support in the current repository slice\n\
             - reports the current host target classification and first-class ts4 backend targets"
    );
}

pub(super) fn print_tsconfig_help() {
    println!(
        "ts4 tsconfig\n\
         \n\
         Usage:\n\
           cargo run --bin ts4 -- tsconfig [path] [--graph] [--json]\n\
         \n\
         Behavior:\n\
           - loads `tsconfig.json` / JSONC with relative `extends` merging and baseline diagnostics\n\
           - `--graph` follows project references, resolves referenced config files, and prints dependency-first project order\n\
           - prints normalized files/include/exclude/references plus accepted compiler options\n\
           - surfaces source-intent `module` hints separately from semantically honored options\n\
           - exits non-zero when the config contains ts4-rejected option errors\n\
         \n\
         Options:\n\
           --graph               print the normalized multi-project reference graph\n\
           --json                print the normalized config as JSON\n\
           --help, -h            show this help text"
    );
}