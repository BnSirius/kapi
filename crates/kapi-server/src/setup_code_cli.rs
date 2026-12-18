//! `kapi setup-code --data-dir D`: prints the active one-time setup code of a server that runs
//! in setup mode (`kapi serve --role server --setup`), read through its owner-only Unix socket
//! (`<data_dir>/kapi-setup.sock`, K57). The code is memory-only in the server; this command
//! never stores it. Works with `docker compose exec kapi kapi setup-code --data-dir /data`.
use crate::{CliError, Env, Outcome, GENERIC};
use kapi_api::setup_socket::socket_path;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

pub(crate) fn run(data_dir: &Path, env: &mut Env) -> Outcome {
    let stream = UnixStream::connect(socket_path(data_dir)).map_err(|_| {
        CliError::new(
            "Bekleyen bir ilk kurulum yok (kurulum soketi bulunamadı). Kasa zaten kurulmuş \
             olabilir; ya da sunucu `--setup` ile başlamadı ya da bu veri dizinini \
             kullanmıyor.",
        )
    })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut reply = String::new();
    BufReader::new(stream)
        .read_line(&mut reply)
        .map_err(|_| CliError::new(GENERIC))?;
    let reply = reply.trim();
    if let Some(code) = reply.strip_prefix("code ") {
        let _ = writeln!(env.out, "{code}");
        return Ok(());
    }
    match reply {
        "void" => Err(CliError::new(
            "Kurulum kodu tükendi (çok fazla yanlış deneme). Yeni kod için sunucuyu yeniden başlat.",
        )),
        "none" => Err(CliError::new("Kurulum tamamlanmış; bekleyen kod yok.")),
        _ => Err(CliError::new(GENERIC)),
    }
}
