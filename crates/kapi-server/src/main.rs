//! `kapi` — the Rust port of the Python CLI (`kapi init|serve|token ...`).
use kapi_server::{run, Env};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut env = Env::terminal();
    std::process::exit(run(&args, &mut env));
}
