//! `kapi-tray` — the Rust port of the optional tray (Python `kapi-tray`).
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let context = kapi_desktop::cli::Context::from_env();
    let code = kapi_desktop::cli::main(
        &args,
        &context,
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    );
    std::process::exit(code);
}
