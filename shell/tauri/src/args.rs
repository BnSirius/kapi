//! Command line of the kapi desktop program. Pure, so it can be unit tested.

use std::path::PathBuf;

pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 8765;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub host: String,
    pub port: u16,
    /// Passed to the tray's "start at login" entry (same meaning as `kapi-tray --data-dir`).
    pub data_dir: Option<PathBuf>,
    /// Start with the tray icon only; the window opens on "Aç" or a second launch.
    pub background: bool,
    /// No tray icon (and no "start at login" entry behind it): the window is the whole program and
    /// closing it ends the program. Meant for trying the wizard with a throwaway `--data-dir`.
    pub no_tray: bool,
    /// Development only: open this URL directly (no tray, no single instance, no local login,
    /// the program exits when the window closes). Also read from `KAPI_SHELL_URL`.
    pub dev_url: Option<String>,
    pub disable_dmabuf: bool,
}

/// `env_url` is the value of `KAPI_SHELL_URL`; `--url` wins over it.
pub fn parse_args(
    args: impl Iterator<Item = String>,
    env_url: Option<String>,
) -> Result<Args, String> {
    let mut out = Args {
        host: DEFAULT_HOST.to_owned(),
        port: DEFAULT_PORT,
        data_dir: None,
        background: false,
        no_tray: false,
        dev_url: if cfg!(debug_assertions) {
            env_url.filter(|v| !v.is_empty())
        } else {
            None
        },
        disable_dmabuf: false,
    };
    let mut args = args;
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_owned(), Some(v.to_owned())),
            _ => (arg, None),
        };
        let mut value = || {
            inline
                .clone()
                .or_else(|| args.next())
                .ok_or_else(|| format!("{flag} bir değer ister"))
        };
        match flag.as_str() {
            "--host" => out.host = value()?,
            "--port" => {
                out.port = value()?
                    .parse::<u16>()
                    .ok()
                    .filter(|p| *p != 0)
                    .ok_or("Port 1–65535 arasında olmalı")?
            }
            "--data-dir" => {
                let dir = PathBuf::from(value()?);
                let text = dir.to_string_lossy();
                if !dir.is_absolute() || text.chars().any(|c| (c as u32) < 32 || c as u32 == 127) {
                    return Err(
                        "Veri dizini mutlak yol olmalı ve denetim karakteri içermemeli".into(),
                    );
                }
                out.data_dir = Some(dir);
            }
            #[cfg(debug_assertions)]
            "--url" => out.dev_url = Some(value()?),
            "--background" => out.background = true,
            "--no-tray" => out.no_tray = true,
            "--disable-dmabuf" => out.disable_dmabuf = true,
            other => return Err(format!("bilinmeyen argüman: {other}")),
        }
    }
    if out.no_tray && out.background {
        return Err("--no-tray ile --background birlikte kullanılamaz (pencere olmazdı)".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(list: &[&str], env: Option<&str>) -> Result<Args, String> {
        parse_args(
            list.iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
                .into_iter(),
            env.map(str::to_owned),
        )
    }

    #[test]
    fn defaults() {
        let args = parse(&[], None).unwrap();
        assert_eq!((args.host.as_str(), args.port), ("127.0.0.1", 8765));
        assert!(args.dev_url.is_none() && !args.background && !args.disable_dmabuf);
        assert!(!args.no_tray);
        assert!(args.data_dir.is_none());
    }

    #[test]
    fn flags_in_both_forms() {
        let base = [
            "--host",
            "::1",
            "--port=9000",
            "--data-dir",
            "/var/kapi",
            "--background",
            "--disable-dmabuf",
        ];
        if cfg!(debug_assertions) {
            let mut argv = base.to_vec();
            argv.push("--url=http://127.0.0.1:1/");
            let args = parse(&argv, Some("http://ignored.example/")).unwrap();
            assert_eq!((args.host.as_str(), args.port), ("::1", 9000));
            assert_eq!(args.data_dir, Some(PathBuf::from("/var/kapi")));
            assert!(args.background && args.disable_dmabuf && !args.no_tray);
            assert_eq!(args.dev_url.as_deref(), Some("http://127.0.0.1:1/"));
        } else {
            let args = parse(&base, Some("http://ignored.example/")).unwrap();
            assert_eq!((args.host.as_str(), args.port), ("::1", 9000));
            assert_eq!(args.data_dir, Some(PathBuf::from("/var/kapi")));
            assert!(args.background && args.disable_dmabuf && !args.no_tray);
            assert!(args.dev_url.is_none());
            assert!(parse(&["--url=http://127.0.0.1:1/"], None).is_err());
        }
    }

    #[test]
    fn the_demo_flags_set_a_throwaway_layout() {
        let args = parse(
            &[
                "--data-dir=/tmp/kapi-sihirbaz-deneme",
                "--port",
                "8799",
                "--no-tray",
            ],
            None,
        )
        .unwrap();
        assert_eq!(args.port, 8799);
        assert_eq!(
            args.data_dir,
            Some(PathBuf::from("/tmp/kapi-sihirbaz-deneme"))
        );
        assert!(args.no_tray && !args.background);
    }

    #[test]
    fn env_url_is_the_fallback_and_empty_is_ignored() {
        let expected = if cfg!(debug_assertions) {
            Some("http://127.0.0.1:2/")
        } else {
            None
        };
        assert_eq!(
            parse(&[], Some("http://127.0.0.1:2/"))
                .unwrap()
                .dev_url
                .as_deref(),
            expected
        );
        assert!(parse(&[], Some("")).unwrap().dev_url.is_none());
    }

    #[test]
    fn rejects_bad_input() {
        for bad in [
            &["--url"][..],
            &["--port"],
            &["--port", "0"],
            &["--port", "70000"],
            &["--port", "x"],
            &["--data-dir", "relative"],
            &["--data-dir", "/a\nb"],
            &["--no-tray", "--background"],
            &["--bogus"],
            &["positional"],
        ] {
            assert!(parse(bad, None).is_err(), "{bad:?}");
        }
    }
}
