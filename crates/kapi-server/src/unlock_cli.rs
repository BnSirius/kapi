//! `kapi unlock --data-dir D`: unlocks a running server through its owner-only Unix socket
//! (`<data_dir>/kapi-unlock.sock`, V3), independent of the network login limiter. Works with
//! `docker compose exec kapi kapi unlock --data-dir /data`. The password comes from the hidden
//! prompt (a plain stdin line when stdin is not a terminal) and is never echoed.
use crate::{prompt_secret, CliError, Env, Outcome, GENERIC};
use kapi_api::unlock_socket::socket_path;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;
use zeroize::Zeroizing;

pub(crate) fn unlock(data_dir: &Path, env: &mut Env) -> Outcome {
    let path = socket_path(data_dir);
    let mut stream = UnixStream::connect(&path).map_err(|_| {
        CliError::new(
            "Çalışan bir kapi sunucusu bulunamadı (kilit açma soketi yok). Sunucunun \
             bu veri dizinini kullandığını ve aynı kullanıcıyla çalıştığını kontrol et.",
        )
    })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let password = prompt_secret(env, "Parola: ");
    let payload = Zeroizing::new(format!("{}\n", password.as_str()));
    stream
        .write_all(payload.as_bytes())
        .map_err(|_| CliError::new(GENERIC))?;
    let mut reply = String::new();
    BufReader::new(stream)
        .read_line(&mut reply)
        .map_err(|_| CliError::new(GENERIC))?;
    let reply = reply.trim();
    match reply {
        "ok" => {
            let _ = writeln!(env.out, "Kasa açık.");
            Ok(())
        }
        "wrong" => Err(CliError::new("Parola yanlış.")),
        "old" => Err(CliError::new(
            "Kasa eski bir kapi sürümüyle oluşturulmuş; bu sürüm açamıyor. Parolan doğru olabilir.",
        )),
        "failed" => Err(CliError::new(
            "Kasa açılamadı (parola sorunu değil). Kayıtlara bak.",
        )),
        other => match other
            .strip_prefix("wait ")
            .and_then(|n| n.parse::<u64>().ok())
        {
            Some(n) => Err(CliError(format!(
                "Çok sık deneme; {n} sn sonra yeniden dene."
            ))),
            None => Err(CliError::new(GENERIC)),
        },
    }
}
