//! 6.2: non-secret `serve` settings from a `kapi.toml` file and `KAPI_*` variables.
//! Precedence: command line > environment > file > default. Secrets never live here: a
//! secret-looking key (file or environment) is an error, as is every unknown key.
//!
//! The file is a strict TOML subset (flat `key = value` lines, `#` comments, basic/literal
//! strings, integers, arrays of strings); tables and every other TOML feature are rejected.
//! The unlock password is not a setting: it is typed into the panel or `kapi unlock`-style
//! flows, never read from here.
use crate::Role;
use kapi_api::http::Cidr;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

/// Default listen address: loopback only, for every role (a reverse proxy connects to it).
pub const DEFAULT_HOST: &str = "127.0.0.1";
pub(crate) const DEFAULT_PORT: u16 = 8765;

pub fn is_loopback(host: &str) -> bool {
    host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

const MAX_FILE: u64 = 64 * 1024;
const KEYS: &[&str] = &[
    "role",
    "host",
    "port",
    "allowed_hosts",
    "trusted_proxies",
    "public_cors_origins",
    "max_connections",
    "data_dir",
    "setup",
];
const SECRETISH: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "key",
    "recovery",
    "credential",
    "auth",
    "cookie",
];

#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Settings {
    pub role: Option<Role>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub data_dir: Option<PathBuf>,
    pub allowed_hosts: Vec<String>,
    pub trusted_proxies: Vec<Cidr>,
    /// 6.8: normalized origins allowed to read `/public/*` from a browser (`kapi_api::cors`).
    pub public_cors_origins: Vec<String>,
    pub max_connections: Option<usize>,
    /// 6.9: start in first-run setup mode when the data directory has no vault yet.
    pub setup: Option<bool>,
}

/// Parsed CLI arguments for `kapi serve`.
///
/// `settings` holds the keys shared with `KAPI_*` and `kapi.toml`; the remaining fields exist
/// on the command line only.
#[derive(Debug, Default)]
pub(crate) struct ServeCli {
    pub(crate) settings: Settings,
    /// Raw `--public-cors-origin` values; validated in [`resolve_serve`] with an explicit error.
    pub(crate) raw_public_cors_origins: Vec<String>,
    pub(crate) config: Option<PathBuf>,
    pub(crate) panel_dir: Option<PathBuf>,
    pub(crate) demo: bool,
    pub(crate) unlock_with_device: bool,
    pub(crate) no_tray: bool,
    pub(crate) setup_app: bool,
    pub(crate) exit_on_stdin_eof: bool,
}

/// Merged, defaulted and invariant-checked configuration for `kapi serve`.
#[derive(Debug)]
pub(crate) struct ResolvedServeConfig {
    pub(crate) data_dir: PathBuf,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) panel_dir: Option<PathBuf>,
    pub(crate) role: Role,
    pub(crate) allowed_hosts: Vec<String>,
    pub(crate) trusted_proxies: Vec<Cidr>,
    pub(crate) public_cors_origins: Vec<String>,
    pub(crate) max_connections: Option<usize>,
    pub(crate) unlock_with_device: bool,
    pub(crate) no_tray: bool,
    pub(crate) setup: bool,
    pub(crate) setup_app: bool,
    pub(crate) exit_on_stdin_eof: bool,
    pub(crate) demo: bool,
}

impl Settings {
    /// `self` wins; `lower` fills what `self` leaves unset (lists replace, never merge).
    pub fn or(self, lower: Settings) -> Settings {
        Settings {
            role: self.role.or(lower.role),
            host: self.host.or(lower.host),
            port: self.port.or(lower.port),
            data_dir: self.data_dir.or(lower.data_dir),
            allowed_hosts: if self.allowed_hosts.is_empty() {
                lower.allowed_hosts
            } else {
                self.allowed_hosts
            },
            trusted_proxies: if self.trusted_proxies.is_empty() {
                lower.trusted_proxies
            } else {
                self.trusted_proxies
            },
            public_cors_origins: if self.public_cors_origins.is_empty() {
                lower.public_cors_origins
            } else {
                self.public_cors_origins
            },
            max_connections: self.max_connections.or(lower.max_connections),
            setup: self.setup.or(lower.setup),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Value {
    Str(String),
    Int(i64),
    List(Vec<String>),
}

/// A bare host name as the Host check compares it (no port, scheme, path; IPv6 in brackets).
pub(crate) fn valid_allowed_host(host: &str) -> Option<String> {
    let host = host.to_lowercase();
    let bracketed = host.starts_with('[') && host.ends_with(']');
    (!(host.is_empty()
        || host.contains(['/', ' ', '@', '\t'])
        || (host.contains(':') && !bracketed)))
        .then_some(host)
}

/// 6.8: validates and normalizes every origin of a list (`*` and anything but an exact
/// `scheme://host[:port]` is refused); duplicates collapse. The error is fixed text.
pub(crate) fn parse_origins(items: &[String]) -> Result<Vec<String>, &'static str> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let origin = kapi_api::cors::parse_origin(item)?;
        if !out.contains(&origin) {
            out.push(origin);
        }
    }
    Ok(out)
}

fn secretish(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SECRETISH.iter().any(|word| lower.contains(word))
}

fn set(settings: &mut Settings, key: &str, value: Value) -> Result<(), String> {
    let bad = |what: &str| format!("`{key}` geçersiz: {what}");
    let number = |value: &Value| match value {
        Value::Int(n) => u64::try_from(*n).ok(),
        Value::Str(s) => s.trim().parse::<u64>().ok(),
        Value::List(_) => None,
    };
    let list = |value: Value| match value {
        Value::List(items) => items,
        Value::Str(s) => s
            .split([',', ' ', '\t'])
            .filter(|item| !item.is_empty())
            .map(str::to_owned)
            .collect(),
        Value::Int(n) => vec![n.to_string()],
    };
    match key {
        "role" => match value {
            Value::Str(role) => {
                settings.role =
                    Some(Role::parse(&role).ok_or_else(|| bad("`desktop` ya da `server` olmalı"))?);
            }
            _ => return Err(bad("`desktop` ya da `server` olmalı")),
        },
        "host" => match value {
            Value::Str(host) if !host.is_empty() && !host.contains(char::is_whitespace) => {
                settings.host = Some(host)
            }
            _ => return Err(bad("bir adres olmalı")),
        },
        "port" => match number(&value) {
            Some(port @ 1..=65535) => settings.port = Some(port as u16),
            _ => return Err(bad("1-65535 arası olmalı")),
        },
        "max_connections" => match number(&value) {
            Some(n) if n >= 1 => {
                settings.max_connections = Some(usize::try_from(n).map_err(|_| bad("çok büyük"))?)
            }
            _ => return Err(bad("en az 1 olmalı")),
        },
        "setup" => {
            settings.setup = Some(match &value {
                Value::Int(1) => true,
                Value::Int(0) => false,
                Value::Str(s)
                    if matches!(s.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on") =>
                {
                    true
                }
                Value::Str(s)
                    if matches!(
                        s.to_ascii_lowercase().as_str(),
                        "" | "0" | "false" | "no" | "off"
                    ) =>
                {
                    false
                }
                _ => return Err(bad("`1` ya da `0` olmalı")),
            })
        }
        "data_dir" => match value {
            Value::Str(dir) if !dir.is_empty() => settings.data_dir = Some(PathBuf::from(dir)),
            _ => return Err(bad("bir yol olmalı")),
        },
        "allowed_hosts" => {
            settings.allowed_hosts = list(value)
                .iter()
                .map(|host| {
                    valid_allowed_host(host).ok_or_else(|| bad("yalnız ad (port, şema, yol yok)"))
                })
                .collect::<Result<_, _>>()?;
        }
        "trusted_proxies" => {
            settings.trusted_proxies = list(value)
                .iter()
                .map(|item| {
                    Cidr::parse(item)
                        .ok_or_else(|| bad("IP ya da CIDR (en az /8, IPv6 için /32) olmalı"))
                })
                .collect::<Result<_, _>>()?;
        }
        "public_cors_origins" => {
            settings.public_cors_origins =
                parse_origins(&list(value)).map_err(|why| format!("`{key}` geçersiz: {why}"))?;
        }
        _ => unreachable!("keys are checked before"),
    }
    Ok(())
}

fn check_key(key: &str, origin: &str) -> Result<(), String> {
    if secretish(key) {
        return Err(format!(
            "`{key}` gizli bir değere benziyor; {origin} yalnız gizli olmayan ayarlar içindir."
        ));
    }
    if !KEYS.contains(&key) {
        return Err(format!("`{key}` bilinmeyen bir ayar ({origin})."));
    }
    Ok(())
}

/// Parses the file text. Errors are fixed text plus the key or line number, never file content.
pub(crate) fn parse_file(text: &str) -> Result<Settings, String> {
    let mut settings = Settings::default();
    let mut seen: Vec<String> = Vec::new();
    let mut p = Reader {
        chars: text.chars().collect(),
        at: 0,
        line: 1,
    };
    loop {
        p.skip_blank();
        if p.peek().is_none() {
            break;
        }
        let key = p.key()?;
        p.skip_inline();
        if p.next() != Some('=') {
            return Err(p.fail("`=` bekleniyordu"));
        }
        p.skip_inline();
        let value = p.value()?;
        p.skip_inline();
        if p.peek() == Some('#') {
            p.skip_comment();
        }
        match p.peek() {
            None | Some('\n') | Some('\r') => {}
            _ => return Err(p.fail("satır sonu bekleniyordu")),
        }
        check_key(&key, "kapi.toml")?;
        if seen.contains(&key) {
            return Err(format!("`{key}` birden çok kez verilmiş."));
        }
        set(&mut settings, &key, value)?;
        seen.push(key);
    }
    Ok(settings)
}

struct Reader {
    chars: Vec<char>,
    at: usize,
    line: usize,
}

impl Reader {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }
    fn next(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.at += 1;
        }
        if c == Some('\n') {
            self.line += 1;
        }
        c
    }
    fn fail(&self, what: &str) -> String {
        format!("kapi.toml satır {}: {what}.", self.line)
    }
    fn skip_inline(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.at += 1;
        }
    }
    fn skip_comment(&mut self) {
        while !matches!(self.peek(), None | Some('\n')) {
            self.at += 1;
        }
    }
    fn skip_blank(&mut self) {
        loop {
            match self.peek() {
                Some(' ' | '\t' | '\r' | '\n') => {
                    self.next();
                }
                Some('#') => self.skip_comment(),
                _ => break,
            }
        }
    }
    fn key(&mut self) -> Result<String, String> {
        let start = self.at;
        while matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            self.at += 1;
        }
        if start == self.at {
            return Err(self.fail("ayar adı bekleniyordu (tablo ve tırnaklı ad desteklenmez)"));
        }
        Ok(self.chars[start..self.at].iter().collect())
    }
    fn string(&mut self) -> Result<String, String> {
        let quote = self.next().unwrap_or('"');
        let mut out = String::new();
        loop {
            match self.next() {
                None | Some('\n') => return Err(self.fail("metin kapatılmamış")),
                Some(c) if c == quote => return Ok(out),
                Some('\\') if quote == '"' => match self.next() {
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    _ => return Err(self.fail("desteklenmeyen kaçış")),
                },
                Some(c) => out.push(c),
            }
        }
    }
    fn value(&mut self) -> Result<Value, String> {
        match self.peek() {
            Some('"' | '\'') => {
                if self.chars[self.at..].starts_with(&['"', '"', '"'])
                    || self.chars[self.at..].starts_with(&['\'', '\'', '\''])
                {
                    return Err(self.fail("çok satırlı metin desteklenmez"));
                }
                self.string().map(Value::Str)
            }
            Some('[') => {
                self.next();
                let mut items = Vec::new();
                loop {
                    self.skip_blank();
                    match self.peek() {
                        Some(']') => {
                            self.next();
                            return Ok(Value::List(items));
                        }
                        Some('"' | '\'') => items.push(self.string()?),
                        _ => return Err(self.fail("dizide yalnız metin olabilir")),
                    }
                    self.skip_blank();
                    match self.peek() {
                        Some(',') => {
                            self.next();
                        }
                        Some(']') => {}
                        _ => return Err(self.fail("`,` ya da `]` bekleniyordu")),
                    }
                }
            }
            Some(c) if c.is_ascii_digit() => {
                let start = self.at;
                while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                    self.at += 1;
                }
                let text: String = self.chars[start..self.at].iter().collect();
                text.parse()
                    .map(Value::Int)
                    .map_err(|_| self.fail("sayı çok büyük"))
            }
            _ => Err(self.fail("desteklenmeyen değer (metin, sayı ya da metin dizisi)")),
        }
    }
}

/// Server settings from `KAPI_*` variables. [`config_path`] handles `KAPI_CONFIG`;
/// the updater and desktop helpers read `KAPI_LIBEXEC_DIR` separately.
pub(crate) fn from_env(vars: &[(String, String)]) -> Result<Settings, String> {
    let mut settings = Settings::default();
    for (name, value) in vars {
        let Some(rest) = name.strip_prefix("KAPI_") else {
            continue;
        };
        if matches!(rest, "CONFIG" | "LIBEXEC_DIR") {
            continue;
        }
        let key = rest.to_ascii_lowercase();
        check_key(&key, &format!("`{name}`"))?;
        set(&mut settings, &key, Value::Str(value.clone()))?;
    }
    Ok(settings)
}

pub(crate) fn config_path(vars: &[(String, String)]) -> Option<PathBuf> {
    vars.iter()
        .find(|(name, value)| name == "KAPI_CONFIG" && !value.is_empty())
        .map(|(_, value)| PathBuf::from(value))
}

pub(crate) fn read_file(path: &Path) -> Result<Settings, String> {
    use std::io::Read;
    let unreadable = || "Yapılandırma dosyası okunamadı.".to_owned();
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    let file = opts.open(path).map_err(|_| unreadable())?;
    let meta = file.metadata().map_err(|_| unreadable())?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return Err(unreadable());
    }
    let mut buf = Vec::new();
    file.take(MAX_FILE + 1)
        .read_to_end(&mut buf)
        .map_err(|_| unreadable())?;
    if buf.len() as u64 > MAX_FILE {
        return Err(unreadable());
    }
    let text = String::from_utf8(buf).map_err(|_| unreadable())?;
    parse_file(&text)
}

/// CLI > env > file. `cli_config` is `--config`; `KAPI_CONFIG` is the fallback path.
pub(crate) fn resolve(
    cli: Settings,
    cli_config: Option<&Path>,
    vars: &[(String, String)],
) -> Result<Settings, String> {
    let env = from_env(vars)?;
    let path = cli_config
        .map(Path::to_path_buf)
        .or_else(|| config_path(vars));
    let file = match path {
        Some(path) => read_file(&path)?,
        None => Settings::default(),
    };
    Ok(cli.or(env).or(file))
}

/// Resolves only `data_dir` using the same precedence as `serve` (used by `kapi update`).
pub(crate) fn resolve_data_dir(
    cli_config: Option<&Path>,
    vars: &[(String, String)],
) -> Result<Option<PathBuf>, String> {
    Ok(resolve(Settings::default(), cli_config, vars)?.data_dir)
}

/// Merges `kapi serve` settings (CLI > `KAPI_*` > `kapi.toml` > defaults) and validates all
/// role, setup and mode invariants in one place.
pub(crate) fn resolve_serve(
    mut cli: ServeCli,
    vars: &[(String, String)],
) -> Result<ResolvedServeConfig, String> {
    cli.settings.public_cors_origins = parse_origins(&cli.raw_public_cors_origins)
        .map_err(|why| format!("`--public-cors-origin` geçersiz: {why}."))?;
    let merged = resolve(cli.settings, cli.config.as_deref(), vars)?;
    let data_dir = merged.data_dir.ok_or_else(|| crate::GENERIC.to_owned())?;
    let role = merged.role.unwrap_or_default();
    let host = merged.host.unwrap_or_else(|| DEFAULT_HOST.to_owned());
    let port = merged.port.unwrap_or(DEFAULT_PORT);
    let setup = merged.setup.unwrap_or(false);
    // K4: the server role unlocks with the web password only; no device key, no auto-unlock.
    if cli.unlock_with_device && !role.unlocks_with_device() {
        return Err(
            "Sunucu rolünde --unlock-with-device kullanılamaz: sunucu yalnız web parolasıyla açılır (kilitli başlar, panelden açılır)."
                .to_owned(),
        );
    }
    // 7.4a: the desktop wizard is a different, code-less mode: desktop role, loopback only, no
    // device auto-unlock (the wizard enrolls the device itself), never together with `--setup`.
    if cli.setup_app {
        if setup {
            return Err(
                "`--setup-app` ile `--setup` birlikte kullanılamaz: biri masaüstü, öteki sunucu kurulumudur."
                    .to_owned(),
            );
        }
        if !role.allows_setup_app() {
            return Err(
                "`--setup-app` yalnız masaüstü rolünde kullanılır; sunucu için `--setup` var."
                    .to_owned(),
            );
        }
        if !is_loopback(&host) {
            return Err(
                "`--setup-app` yalnız loopback adresinde çalışır (127.0.0.1, ::1 ya da localhost)."
                    .to_owned(),
            );
        }
        if cli.unlock_with_device {
            return Err(
                "`--setup-app` ile `--unlock-with-device` birlikte kullanılamaz.".to_owned(),
            );
        }
    }
    // 6.9: a vault-less start is for the server role only; a desktop must never open without one
    // by accident.
    if setup && !role.allows_setup_code() {
        return Err(
            "`--setup` yalnız sunucu rolünde kullanılır (`--role server`); masaüstünde kasa `kapi init` ile ya da uygulama kurulumuyla oluşturulur."
                .to_owned(),
        );
    }
    if cli.demo {
        if cli.unlock_with_device {
            return Err("Demo modunda cihaz anahtarıyla kilit açılamaz.".to_owned());
        }
        if role != Role::Desktop {
            return Err("Demo modu yalnız masaüstü rolünde çalışır.".to_owned());
        }
        if setup || cli.setup_app {
            return Err("Demo modu --setup veya --setup-app ile birlikte kullanılamaz.".to_owned());
        }
        if !is_loopback(&host) {
            return Err(
                "Demo modu yalnız loopback adresinde çalışır (127.0.0.1, ::1 ya da localhost)."
                    .to_owned(),
            );
        }
    }
    Ok(ResolvedServeConfig {
        data_dir,
        host,
        port,
        panel_dir: cli.panel_dir,
        role,
        allowed_hosts: merged.allowed_hosts,
        trusted_proxies: merged.trusted_proxies,
        public_cors_origins: merged.public_cors_origins,
        max_connections: merged.max_connections,
        unlock_with_device: cli.unlock_with_device,
        no_tray: cli.no_tray,
        setup,
        setup_app: cli.setup_app,
        exit_on_stdin_eof: cli.exit_on_stdin_eof,
        demo: cli.demo,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    }

    const FILE: &str = r#"
# kapi.toml
role = "server"
host = '0.0.0.0'   # container
port = 9000
allowed_hosts = ["Kapi.Example.Test",
  "b.example.test", ]
trusted_proxies = ["172.16.0.0/12", "10.0.0.5"]
public_cors_origins = ["https://Site.Example", "http://localhost:8000", "https://site.example:443"]
max_connections = 64
data_dir = "/data"
"#;

    #[test]
    fn parses_a_full_file() {
        let s = parse_file(FILE).unwrap();
        assert_eq!(s.role, Some(Role::Server));
        assert_eq!(s.host.as_deref(), Some("0.0.0.0"));
        assert_eq!(s.port, Some(9000));
        assert_eq!(s.allowed_hosts, ["kapi.example.test", "b.example.test"]);
        assert_eq!(s.trusted_proxies.len(), 2);
        assert!(s.trusted_proxies[0].contains("172.20.1.2".parse().unwrap()));
        assert_eq!(
            s.public_cors_origins,
            ["https://site.example", "http://localhost:8000"]
        );
        assert_eq!(s.max_connections, Some(64));
        assert_eq!(s.data_dir, Some(PathBuf::from("/data")));
    }

    #[test]
    fn rejects_unknown_secret_and_malformed() {
        for bad in [
            "color = \"red\"",
            "password = \"x\"",
            "recovery_key = \"x\"",
            "api_token = \"x\"",
            "[server]\nrole = \"server\"",
            "role = server",
            "role = \"admin\"",
            "port = 0",
            "port = 70000",
            "max_connections = 0",
            "role = \"server\"\nrole = \"desktop\"",
            "allowed_hosts = [\"a.test:443\"]",
            "allowed_hosts = [1]",
            "trusted_proxies = [\"10.0.0.1/8\"]",
            "trusted_proxies = [\"nope\"]",
            "port = 80 80",
            "role = \"a\\q\"",
            "host = \"\"\"x\"\"\"",
            "true = 1",
            "public_cors_origins = [\"*\"]",
            "public_cors_origins = [\"https://*.example\"]",
            "public_cors_origins = [\"site.example\"]",
            "public_cors_origins = [\"https://site.example/\"]",
            "public_cors_origins = [\"https://site.example/x\"]",
            "public_cors_origins = [\"null\"]",
            "public_cors_origins = 1",
        ] {
            assert!(parse_file(bad).is_err(), "{bad}");
        }
        // the error never echoes a secret value
        let err = parse_file("password = \"hunter2hunter2\"").unwrap_err();
        assert!(!err.contains("hunter2"));
    }

    #[test]
    fn precedence_is_cli_env_file() {
        let dir = std::env::temp_dir().join(format!("kapi-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("kapi.toml");
        std::fs::write(
            &path,
            "port = 1111\nhost = \"10.0.0.1\"\nmax_connections = 5\n",
        )
        .unwrap();
        let env = vars(&[("KAPI_PORT", "2222"), ("KAPI_HOST", "10.0.0.2")]);
        let cli = Settings {
            host: Some("10.0.0.3".into()),
            ..Settings::default()
        };
        let s = resolve(cli, Some(&path), &env).unwrap();
        assert_eq!(s.host.as_deref(), Some("10.0.0.3")); // cli
        assert_eq!(s.port, Some(2222)); // env over file
        assert_eq!(s.max_connections, Some(5)); // file
        assert_eq!(s.role, None); // default stays unset
                                  // KAPI_CONFIG is the fallback path
        let env = vars(&[("KAPI_CONFIG", path.to_str().unwrap())]);
        let s = resolve(Settings::default(), None, &env).unwrap();
        assert_eq!(s.port, Some(1111));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn env_lists_unknown_and_secret_names() {
        let s = from_env(&vars(&[
            ("KAPI_ALLOWED_HOSTS", "a.test, b.test"),
            ("KAPI_TRUSTED_PROXIES", "172.28.0.0/16,fd12:3456::/32"),
            (
                "KAPI_PUBLIC_CORS_ORIGINS",
                "https://a.test, http://localhost:5173 https://a.test",
            ),
            ("PATH", "/bin"),
        ]))
        .unwrap();
        assert_eq!(
            s.public_cors_origins,
            ["https://a.test", "http://localhost:5173"]
        );
        assert_eq!(s.allowed_hosts, ["a.test", "b.test"]);
        assert_eq!(s.trusted_proxies.len(), 2);
        assert!(from_env(&vars(&[("KAPI_PASSWORD", "x")])).is_err());
        assert!(from_env(&vars(&[("KAPI_RECOVERY_KEY", "x")])).is_err());
        assert!(from_env(&vars(&[("KAPI_WHATEVER", "x")])).is_err());
        assert!(from_env(&vars(&[("KAPI_PORT", "abc")])).is_err());
        assert!(from_env(&vars(&[("KAPI_PUBLIC_CORS_ORIGINS", "*")])).is_err());
        assert!(from_env(&vars(&[("KAPI_PUBLIC_CORS_ORIGINS", "https://a.test/x")])).is_err());
    }

    #[test]
    fn env_leaves_libexec_dir_to_its_consumers() {
        let mut env = vars(&[
            ("KAPI_LIBEXEC_DIR", "/opt/kapi/libexec"),
            ("KAPI_PORT", "9000"),
        ]);
        assert_eq!(from_env(&env).unwrap().port, Some(9000));
        env.push(("KAPI_UNKNOWN".into(), "x".into()));
        assert!(from_env(&env).unwrap_err().contains("bilinmeyen bir ayar"));
    }

    #[test]
    fn setup_flag_comes_from_env_and_file_and_is_strict() {
        for (text, want) in [
            ("1", true),
            ("true", true),
            ("0", false),
            ("", false),
            ("off", false),
        ] {
            let s = from_env(&vars(&[("KAPI_SETUP", text)])).unwrap();
            assert_eq!(s.setup, Some(want), "{text:?}");
        }
        assert!(from_env(&vars(&[("KAPI_SETUP", "maybe")])).is_err());
        assert_eq!(parse_file("setup = 1\n").unwrap().setup, Some(true));
        assert_eq!(parse_file("setup = \"0\"\n").unwrap().setup, Some(false));
        assert!(parse_file("setup = 2\n").is_err());
        // unset stays unset, and a lower source fills it
        let s = Settings::default().or(Settings {
            setup: Some(true),
            ..Settings::default()
        });
        assert_eq!(s.setup, Some(true));
        assert_eq!(Settings::default().setup, None);
    }

    #[test]
    fn missing_or_oversized_file_is_an_error() {
        assert!(read_file(Path::new("/nonexistent/kapi.toml")).is_err());
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.toml");
        std::fs::write(&big, "#".repeat(MAX_FILE as usize + 1)).unwrap();
        assert!(read_file(&big).is_err());

        #[cfg(unix)]
        {
            use std::ffi::CString;
            use std::os::unix::ffi::OsStrExt;
            let fifo = dir.path().join("cfg.fifo");
            let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
            // SAFETY: NUL-terminated path in a private tempdir.
            assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
            assert!(read_file(&fifo).is_err());
        }
    }

    #[test]
    fn resolve_serve_applies_defaults_and_enforces_env_invariants() {
        let cli = ServeCli {
            settings: Settings {
                data_dir: Some(PathBuf::from("/data")),
                ..Settings::default()
            },
            ..ServeCli::default()
        };
        let resolved = resolve_serve(cli, &[]).unwrap();
        assert_eq!(resolved.host, DEFAULT_HOST);
        assert_eq!(resolved.port, DEFAULT_PORT);
        assert_eq!(resolved.role, Role::Desktop);
        assert!(!resolved.setup);

        // Env setup=1 conflicts with CLI --setup-app and requires server role.
        let cli = ServeCli {
            settings: Settings {
                data_dir: Some(PathBuf::from("/data")),
                ..Settings::default()
            },
            setup_app: true,
            ..ServeCli::default()
        };
        assert!(resolve_serve(cli, &vars(&[("KAPI_SETUP", "1")]))
            .unwrap_err()
            .contains("birlikte kullanılamaz"));

        // Env host non-loopback conflicts with --setup-app.
        let cli = ServeCli {
            settings: Settings {
                data_dir: Some(PathBuf::from("/data")),
                ..Settings::default()
            },
            setup_app: true,
            ..ServeCli::default()
        };
        assert!(resolve_serve(cli, &vars(&[("KAPI_HOST", "0.0.0.0")]))
            .unwrap_err()
            .contains("loopback"));

        // Env role=server conflicts with --unlock-with-device.
        let cli = ServeCli {
            settings: Settings {
                data_dir: Some(PathBuf::from("/data")),
                ..Settings::default()
            },
            unlock_with_device: true,
            ..ServeCli::default()
        };
        assert!(resolve_serve(cli, &vars(&[("KAPI_ROLE", "server")]))
            .unwrap_err()
            .contains("Sunucu rolünde --unlock-with-device"));

        // Demo mode refuses device unlock first, then reports unavailable.
        let cli = ServeCli {
            settings: Settings {
                data_dir: Some(PathBuf::from("/data")),
                ..Settings::default()
            },
            demo: true,
            unlock_with_device: true,
            ..ServeCli::default()
        };
        assert_eq!(
            resolve_serve(cli, &[]).unwrap_err(),
            "Demo modunda cihaz anahtarıyla kilit açılamaz."
        );
    }
}
