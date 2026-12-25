//! Typed CLI parser: every subcommand accepts only its own flags and positionals.
use crate::config::{self, ServeCli};
use crate::game_wrap_cli::{
    clean_flag_text, GameWrapArgs, DEFAULT_MIN_SECONDS, DEFAULT_TOKEN_ENV, DEFAULT_URL,
};
use crate::Role;
use kapi_api::http::Cidr;
use kapi_store::tokens::SCOPES;
use std::path::PathBuf;

#[derive(Debug)]
pub(crate) enum Command {
    Help,
    Version,
    LaunchApp {
        background: bool,
    },
    Doctor(DoctorOptions),
    Init(PathBuf),
    Serve(ServeCli),
    Token(PathBuf, TokenAction),
    Device(PathBuf, DeviceAction),
    Autostart(PathBuf, Option<String>, AutostartAction),
    Sync(PathBuf, SyncAction),
    Export(PathBuf, ExportArgs),
    Mcp(McpArgs),
    Query(PathBuf, QueryArgs),
    Import(PathBuf, ImportArgs),
    Account(PathBuf, AccountAction),
    Update {
        data_dir: Option<PathBuf>,
        config: Option<PathBuf>,
        action: UpdateAction,
    },
    Unlock(PathBuf),
    SetupCode(PathBuf),
    GameWrap(GameWrapArgs),
}

#[derive(Debug)]
pub(crate) enum TokenAction {
    Create { name: String, scopes: Vec<String> },
    List,
    Revoke(String),
}

#[derive(Debug)]
pub(crate) enum DeviceAction {
    Enroll,
    Revoke,
    Status,
}

#[derive(Debug)]
pub(crate) enum AutostartAction {
    Enable,
    Disable,
    Status,
}

#[derive(Debug)]
pub(crate) enum AccountAction {
    Password,
    RotateRecoveryKey,
}

#[derive(Debug)]
pub(crate) enum UpdateAction {
    Check,
    Apply,
}

#[derive(Debug, Default)]
pub(crate) struct ExportArgs {
    pub(crate) format: Option<String>,
    pub(crate) kind: Option<String>,
    pub(crate) start: Option<String>,
    pub(crate) end: Option<String>,
    pub(crate) out: Option<PathBuf>,
}

#[derive(Debug, Default)]
pub(crate) struct McpArgs {
    pub(crate) url: Option<String>,
    pub(crate) token_env: Option<String>,
    pub(crate) token_file: Option<PathBuf>,
}

#[derive(Debug, Default)]
pub(crate) struct QueryArgs {
    pub(crate) view: Option<String>,
    pub(crate) kind: Option<String>,
    pub(crate) event_type: Option<String>,
    pub(crate) start: Option<String>,
    pub(crate) end: Option<String>,
    pub(crate) limit: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct ImportArgs {
    pub(crate) format: Option<String>,
    pub(crate) input: Option<PathBuf>,
    pub(crate) dry_run: bool,
    pub(crate) json: bool,
}

#[derive(Debug)]
pub(crate) enum SyncAction {
    Status,
    Enable(PathBuf),
    Invite,
    Join(PathBuf, Option<String>, Option<PathBuf>),
    JoinConfirm(Option<PathBuf>),
    JoinFinish(Option<PathBuf>),
    Approve(Option<PathBuf>),
    Reject,
    Finalize(Option<PathBuf>),
    Revoke(String),
    Capsule(String),
    CapsuleInstall(Option<PathBuf>),
    PushTarget(String, Option<String>),
    PushClear,
    MigrateToServer(Option<String>, Option<String>, bool),
    Leave(Vec<(String, String)>, Vec<String>, bool),
    LeaveApprove(String),
    HistoryGrant,
    Disable,
}

#[derive(Debug, Default)]
pub(crate) struct DoctorOptions {
    pub(crate) data_dir: Option<PathBuf>,
    pub(crate) json: bool,
}

struct Flag<'a> {
    name: &'a str,
    inline: Option<&'a str>,
}

struct Flags<'a> {
    iter: std::slice::Iter<'a, String>,
}

impl<'a> Flags<'a> {
    fn new(args: &'a [String]) -> Self {
        Self { iter: args.iter() }
    }

    fn next(&mut self) -> Option<Flag<'a>> {
        let arg = self.iter.next()?;
        match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => Some(Flag {
                name,
                inline: Some(value),
            }),
            _ => Some(Flag {
                name: arg.as_str(),
                inline: None,
            }),
        }
    }

    fn value(&mut self, flag: &Flag<'_>) -> Result<String, ()> {
        flag.inline
            .map(str::to_owned)
            .or_else(|| self.iter.next().cloned())
            .ok_or(())
    }

    fn path(&mut self, flag: &Flag<'_>) -> Result<PathBuf, ()> {
        Ok(PathBuf::from(self.value(flag)?))
    }
}

fn with_data_dir(
    args: &[String],
    mut handle: impl FnMut(Flag<'_>, &mut Flags<'_>) -> Result<(), ()>,
) -> Result<PathBuf, ()> {
    let (mut flags, mut data_dir) = (Flags::new(args), None);
    while let Some(flag) = flags.next() {
        if flag.name == "--data-dir" {
            data_dir = Some(flags.path(&flag)?);
        } else {
            handle(flag, &mut flags)?;
        }
    }
    data_dir.ok_or(())
}

fn data_dir_only(args: &[String]) -> Result<PathBuf, ()> {
    with_data_dir(args, |_, _| Err(()))
}

fn data_dir_and_target(args: &[String]) -> Result<(PathBuf, String), ()> {
    let mut target = None;
    let dir = with_data_dir(args, |flag, _| match flag.name {
        other if !other.starts_with('-') && target.is_none() => {
            target = Some(other.to_owned());
            Ok(())
        }
        _ => Err(()),
    })?;
    Ok((dir, target.ok_or(())?))
}

/// Parses raw CLI arguments into a typed [`Command`]; anything unknown is `Err(())` (exit 2).
pub(crate) fn parse(args: &[String]) -> Result<Command, ()> {
    match args {
        [] => return Ok(Command::LaunchApp { background: false }),
        [single] if single == "--background" => return Ok(Command::LaunchApp { background: true }),
        [single] if single == "--version" => return Ok(Command::Version),
        [single] if matches!(single.as_str(), "--help" | "-h") => return Ok(Command::Help),
        [cmd, rest @ ..] if cmd == "doctor" => return Ok(Command::Doctor(parse_doctor(rest)?)),
        _ => {}
    }
    let (cmd, rest) = args.split_first().ok_or(())?;
    match cmd.as_str() {
        "init" => Ok(Command::Init(data_dir_only(rest)?)),
        "serve" => Ok(Command::Serve(parse_serve(rest)?)),
        "token" => parse_token(rest),
        "device" => parse_device(rest),
        "autostart" => parse_autostart(rest),
        "sync" => parse_sync(rest),
        "export" => parse_export(rest),
        "mcp" => parse_mcp(rest),
        "query" => parse_query(rest),
        "import" => parse_import(rest),
        "password" => Ok(Command::Account(
            data_dir_only(rest)?,
            AccountAction::Password,
        )),
        "recovery-key" => {
            let (action, tail) = rest.split_first().ok_or(())?;
            if action != "rotate" {
                return Err(());
            }
            Ok(Command::Account(
                data_dir_only(tail)?,
                AccountAction::RotateRecoveryKey,
            ))
        }
        "unlock" => Ok(Command::Unlock(data_dir_only(rest)?)),
        "setup-code" => Ok(Command::SetupCode(data_dir_only(rest)?)),
        "update" => parse_update(rest),
        "game-wrap" => parse_game_wrap(rest),
        _ => Err(()),
    }
}

fn parse_doctor(args: &[String]) -> Result<DoctorOptions, ()> {
    let mut options = DoctorOptions::default();
    let mut args = args.iter();
    while let Some(argument) = args.next() {
        match argument.split_once('=') {
            None if argument == "--json" => options.json = true,
            None if argument == "--data-dir" => {
                let path = args
                    .next()
                    .filter(|value| !value.is_empty() && !value.starts_with("--"))
                    .ok_or(())?;
                options.data_dir = Some(PathBuf::from(path));
            }
            Some(("--data-dir", path)) if !path.is_empty() => {
                options.data_dir = Some(PathBuf::from(path));
            }
            _ => return Err(()),
        }
    }
    Ok(options)
}

fn parse_serve(args: &[String]) -> Result<ServeCli, ()> {
    let (mut flags, mut out) = (Flags::new(args), ServeCli::default());
    while let Some(flag) = flags.next() {
        match flag.name {
            "--data-dir" => out.settings.data_dir = Some(flags.path(&flag)?),
            "--host" => out.settings.host = Some(flags.value(&flag)?),
            "--port" => {
                let port: u16 = flags.value(&flag)?.parse().map_err(|_| ())?;
                if port == 0 {
                    return Err(());
                }
                out.settings.port = Some(port);
            }
            "--panel-dir" => out.panel_dir = Some(flags.path(&flag)?),
            "--seed" => {
                flags.value(&flag)?.parse::<i64>().map_err(|_| ())?;
            }
            "--demo" => out.demo = true,
            "--unlock-with-device" => out.unlock_with_device = true,
            "--no-tray" => out.no_tray = true,
            "--setup" => out.settings.setup = Some(true),
            "--setup-app" => out.setup_app = true,
            "--exit-on-stdin-eof" => out.exit_on_stdin_eof = true,
            "--role" => {
                let role = flags.value(&flag)?;
                out.settings.role = Some(Role::parse(&role).ok_or(())?);
            }
            "--allowed-host" => {
                out.settings
                    .allowed_hosts
                    .push(config::valid_allowed_host(&flags.value(&flag)?).ok_or(())?);
            }
            "--trusted-proxy" => {
                out.settings
                    .trusted_proxies
                    .push(Cidr::parse(&flags.value(&flag)?).ok_or(())?);
            }
            "--public-cors-origin" => out.raw_public_cors_origins.push(flags.value(&flag)?),
            "--config" => out.config = Some(flags.path(&flag)?),
            "--max-connections" => {
                let n: usize = flags.value(&flag)?.parse().map_err(|_| ())?;
                if n == 0 {
                    return Err(());
                }
                out.settings.max_connections = Some(n);
            }
            _ => return Err(()),
        }
    }
    Ok(out)
}

fn parse_token(args: &[String]) -> Result<Command, ()> {
    let (action, rest) = args.split_first().ok_or(())?;
    match action.as_str() {
        "create" => {
            let (mut name, mut scopes) = (None, Vec::new());
            let dir = with_data_dir(rest, |flag, flags| match flag.name {
                "--name" => {
                    name = Some(flags.value(&flag)?);
                    Ok(())
                }
                "--scope" => {
                    let scope = flags.value(&flag)?;
                    if !SCOPES.contains(&scope.as_str()) {
                        return Err(());
                    }
                    scopes.push(scope);
                    Ok(())
                }
                _ => Err(()),
            })?;
            if scopes.is_empty() {
                return Err(());
            }
            Ok(Command::Token(
                dir,
                TokenAction::Create {
                    name: name.ok_or(())?,
                    scopes,
                },
            ))
        }
        "list" => Ok(Command::Token(data_dir_only(rest)?, TokenAction::List)),
        "revoke" => {
            let (dir, name) = data_dir_and_target(rest)?;
            Ok(Command::Token(dir, TokenAction::Revoke(name)))
        }
        _ => Err(()),
    }
}

fn parse_device(args: &[String]) -> Result<Command, ()> {
    let (action, rest) = args.split_first().ok_or(())?;
    let action = match action.as_str() {
        "enroll" => DeviceAction::Enroll,
        "revoke" => DeviceAction::Revoke,
        "status" => DeviceAction::Status,
        _ => return Err(()),
    };
    Ok(Command::Device(data_dir_only(rest)?, action))
}

fn parse_autostart(args: &[String]) -> Result<Command, ()> {
    let (action, rest) = args.split_first().ok_or(())?;
    let action = match action.as_str() {
        "enable" => AutostartAction::Enable,
        "disable" => AutostartAction::Disable,
        "status" => AutostartAction::Status,
        _ => return Err(()),
    };
    let mut port = None;
    let dir = with_data_dir(rest, |flag, flags| match flag.name {
        "--port" => {
            port = Some(flags.value(&flag)?);
            Ok(())
        }
        _ => Err(()),
    })?;
    Ok(Command::Autostart(dir, port, action))
}

fn parse_update(args: &[String]) -> Result<Command, ()> {
    let (action, rest) = args.split_first().ok_or(())?;
    let action = match action.as_str() {
        "check" => UpdateAction::Check,
        "apply" => UpdateAction::Apply,
        _ => return Err(()),
    };
    let (mut flags, mut data_dir, mut config) = (Flags::new(rest), None, None);
    while let Some(flag) = flags.next() {
        match flag.name {
            "--data-dir" => data_dir = Some(flags.path(&flag)?),
            "--config" => config = Some(flags.path(&flag)?),
            _ => return Err(()),
        }
    }
    Ok(Command::Update {
        data_dir,
        config,
        action,
    })
}

fn parse_export(args: &[String]) -> Result<Command, ()> {
    let mut out = ExportArgs::default();
    let dir = with_data_dir(args, |flag, flags| {
        match flag.name {
            "--format" => out.format = Some(flags.value(&flag)?),
            "--kind" => out.kind = Some(flags.value(&flag)?),
            "--start" => out.start = Some(flags.value(&flag)?),
            "--end" => out.end = Some(flags.value(&flag)?),
            "--out" => out.out = Some(flags.path(&flag)?),
            _ => return Err(()),
        }
        Ok(())
    })?;
    Ok(Command::Export(dir, out))
}

fn parse_mcp(args: &[String]) -> Result<Command, ()> {
    let (mut flags, mut out) = (Flags::new(args), McpArgs::default());
    while let Some(flag) = flags.next() {
        match flag.name {
            "--url" => out.url = Some(flags.value(&flag)?),
            "--token-env" => out.token_env = Some(flags.value(&flag)?),
            "--token-file" => out.token_file = Some(flags.path(&flag)?),
            _ => return Err(()),
        }
    }
    Ok(Command::Mcp(out))
}

fn parse_query(args: &[String]) -> Result<Command, ()> {
    let mut out = QueryArgs::default();
    let dir = with_data_dir(args, |flag, flags| {
        match flag.name {
            "--view" => out.view = Some(flags.value(&flag)?),
            "--kind" => out.kind = Some(flags.value(&flag)?),
            "--type" => out.event_type = Some(flags.value(&flag)?),
            "--start" => out.start = Some(flags.value(&flag)?),
            "--end" => out.end = Some(flags.value(&flag)?),
            "--limit" => out.limit = Some(flags.value(&flag)?),
            _ => return Err(()),
        }
        Ok(())
    })?;
    Ok(Command::Query(dir, out))
}

fn parse_import(args: &[String]) -> Result<Command, ()> {
    let mut out = ImportArgs::default();
    let dir = with_data_dir(args, |flag, flags| {
        match flag.name {
            "--format" => out.format = Some(flags.value(&flag)?),
            "--input" => out.input = Some(flags.path(&flag)?),
            "--dry-run" if flag.inline.is_none() => out.dry_run = true,
            "--json" if flag.inline.is_none() => out.json = true,
            _ => return Err(()),
        }
        Ok(())
    })?;
    Ok(Command::Import(dir, out))
}

fn parse_sync(args: &[String]) -> Result<Command, ()> {
    let (action, rest) = args.split_first().ok_or(())?;
    let (dir, action) = match action.as_str() {
        "status" | "invite" | "reject" | "push-clear" | "history-grant" | "disable" => {
            let dir = data_dir_only(rest)?;
            let act = match action.as_str() {
                "status" => SyncAction::Status,
                "invite" => SyncAction::Invite,
                "reject" => SyncAction::Reject,
                "push-clear" => SyncAction::PushClear,
                "history-grant" => SyncAction::HistoryGrant,
                _ => SyncAction::Disable,
            };
            (dir, act)
        }
        "join-confirm" | "join-finish" | "approve" | "finalize" | "capsule-install" => {
            let mut input = None;
            let dir = with_data_dir(rest, |flag, flags| match flag.name {
                "--input" => {
                    input = Some(flags.path(&flag)?);
                    Ok(())
                }
                _ => Err(()),
            })?;
            let act = match action.as_str() {
                "join-confirm" => SyncAction::JoinConfirm(input),
                "join-finish" => SyncAction::JoinFinish(input),
                "approve" => SyncAction::Approve(input),
                "finalize" => SyncAction::Finalize(input),
                _ => SyncAction::CapsuleInstall(input),
            };
            (dir, act)
        }
        "revoke" | "capsule" | "leave-approve" => {
            let (dir, target) = data_dir_and_target(rest)?;
            let act = match action.as_str() {
                "revoke" => SyncAction::Revoke(target),
                "capsule" => SyncAction::Capsule(target),
                _ => SyncAction::LeaveApprove(target),
            };
            (dir, act)
        }
        "enable" | "join" => {
            let is_join = action == "join";
            let (mut folder, mut name, mut input) = (None, None, None);
            let dir = with_data_dir(rest, |flag, flags| {
                match flag.name {
                    "--folder" => folder = Some(flags.path(&flag)?),
                    "--name" if is_join => name = Some(flags.value(&flag)?),
                    "--input" if is_join => input = Some(flags.path(&flag)?),
                    _ => return Err(()),
                }
                Ok(())
            })?;
            let folder = folder.ok_or(())?;
            let act = if is_join {
                SyncAction::Join(folder, name, input)
            } else {
                SyncAction::Enable(folder)
            };
            (dir, act)
        }
        "push-target" | "migrate-to-server" => {
            let is_migrate = action == "migrate-to-server";
            let (mut url, mut server_device, mut apply) = (None, None, false);
            let dir = with_data_dir(rest, |flag, flags| {
                match flag.name {
                    "--server-device" => server_device = Some(flags.value(&flag)?),
                    "--apply" if is_migrate => apply = true,
                    other if !other.starts_with('-') && url.is_none() => {
                        url = Some(other.to_owned())
                    }
                    _ => return Err(()),
                }
                Ok(())
            })?;
            let act = if is_migrate {
                SyncAction::MigrateToServer(url, server_device, apply)
            } else {
                SyncAction::PushTarget(url.ok_or(())?, server_device)
            };
            (dir, act)
        }
        "leave" => {
            let (mut handoffs, mut releases, mut force) = (Vec::new(), Vec::new(), false);
            let dir = with_data_dir(rest, |flag, flags| {
                match flag.name {
                    "--handoff" => {
                        let pair = flags.value(&flag)?;
                        let (source, device) = pair.split_once('=').ok_or(())?;
                        if source.is_empty() || device.is_empty() {
                            return Err(());
                        }
                        handoffs.push((source.to_owned(), device.to_owned()));
                    }
                    "--release" => releases.push(flags.value(&flag)?),
                    "--force" => force = true,
                    _ => return Err(()),
                }
                Ok(())
            })?;
            (dir, SyncAction::Leave(handoffs, releases, force))
        }
        _ => return Err(()),
    };
    Ok(Command::Sync(dir, action))
}

fn parse_game_wrap(args: &[String]) -> Result<Command, ()> {
    let sep = args.iter().position(|a| a == "--").ok_or(())?;
    let (flag_args, tail) = args.split_at(sep);
    let command = tail[1..].to_vec();
    if command.is_empty() {
        return Err(());
    }
    let mut flags = Flags::new(flag_args);
    let mut game: Option<String> = None;
    let mut platform: Option<String> = None;
    let mut external_id: Option<String> = None;
    let mut url = DEFAULT_URL.to_owned();
    let mut token_env = DEFAULT_TOKEN_ENV.to_owned();
    let mut token_env_set = false;
    let mut token_file: Option<PathBuf> = None;
    let mut min_seconds = DEFAULT_MIN_SECONDS;
    let mut dry_run = false;

    while let Some(flag) = flags.next() {
        match flag.name {
            "--game" => {
                game = Some(clean_flag_text(&flags.value(&flag)?, 300)?);
            }
            "--platform" => {
                platform = Some(clean_flag_text(&flags.value(&flag)?, 64)?);
            }
            "--external-id" => {
                external_id = Some(clean_flag_text(&flags.value(&flag)?, 128)?);
            }
            "--url" => {
                let raw = flags.value(&flag)?;
                if crate::game_wrap_cli::scrobble_endpoint(&raw).is_err() {
                    return Err(());
                }
                url = raw;
            }
            "--token-env" => {
                let name = flags.value(&flag)?;
                if name.is_empty()
                    || !name.is_ascii()
                    || name.contains(['=', '\0'])
                    || name.chars().any(char::is_whitespace)
                {
                    return Err(());
                }
                token_env = name;
                token_env_set = true;
            }
            "--token-file" => {
                let path = flags.path(&flag)?;
                if path.as_os_str().is_empty() {
                    return Err(());
                }
                token_file = Some(path);
            }
            "--min-seconds" => {
                let seconds: u64 = flags.value(&flag)?.parse().map_err(|_| ())?;
                if seconds > 86_400 * 7 {
                    return Err(());
                }
                min_seconds = seconds;
            }
            "--dry-run" if flag.inline.is_none() => {
                dry_run = true;
            }
            // `--token` and any unknown flag are explicitly refused (never put tokens in argv).
            _ => return Err(()),
        }
    }
    if token_env_set && token_file.is_some() {
        return Err(());
    }
    Ok(Command::GameWrap(GameWrapArgs {
        game: game.ok_or(())?,
        platform,
        external_id,
        url,
        token_env,
        token_file,
        min_seconds,
        dry_run,
        command,
    }))
}
