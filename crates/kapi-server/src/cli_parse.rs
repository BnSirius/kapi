//! Typed CLI parser: every subcommand accepts only its own flags and positionals.
//!
//! [`Parsed`] is kept solely as a narrow internal adapter for the `sync_cli`, `export_cli` and
//! `update_cli` modules, which are outside this refactor's scope.
use crate::serve::{parse_serve, ServeArgs};
use kapi_store::tokens::SCOPES;
use std::path::PathBuf;

#[derive(Debug)]
pub(crate) enum Command {
    Help,
    Version,
    LaunchApp {
        background: bool,
    },
    Doctor(Vec<String>),
    Init(PathBuf),
    Serve(ServeArgs),
    Token(PathBuf, TokenAction),
    Device(PathBuf, DeviceAction),
    Autostart(PathBuf, Option<String>, AutostartAction),
    Sync(PathBuf, SyncAction),
    Export(PathBuf, ExportArgs),
    Account(PathBuf, AccountAction),
    Update {
        data_dir: Option<PathBuf>,
        config: Option<PathBuf>,
        action: UpdateAction,
    },
    Unlock(PathBuf),
    SetupCode(PathBuf),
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

/// Narrow internal view passed to `sync_cli`, `export_cli` and `update_cli`.
#[derive(Debug, Default)]
pub(crate) struct Parsed {
    pub(crate) action: String,
    pub(crate) data_dir: Option<PathBuf>,
    pub(crate) name: Option<String>,
    pub(crate) positional: Option<String>,
    pub(crate) server_device: Option<String>,
    pub(crate) apply: bool,
    pub(crate) handoffs: Vec<(String, String)>,
    pub(crate) releases: Vec<String>,
    pub(crate) force: bool,
    pub(crate) folder: Option<PathBuf>,
    pub(crate) input: Option<PathBuf>,
    pub(crate) format: Option<String>,
    pub(crate) kind: Option<String>,
    pub(crate) start: Option<String>,
    pub(crate) end: Option<String>,
    pub(crate) out: Option<PathBuf>,
}

impl Parsed {
    fn act(action: &str) -> Self {
        Self {
            action: action.to_owned(),
            ..Self::default()
        }
    }
    fn folder(mut self, path: PathBuf) -> Self {
        self.folder = Some(path);
        self
    }
    fn input(mut self, path: Option<PathBuf>) -> Self {
        self.input = path;
        self
    }
    fn pos(mut self, value: String) -> Self {
        self.positional = Some(value);
        self
    }
}

impl SyncAction {
    pub(crate) fn into_parsed(self) -> Parsed {
        match self {
            Self::Status => Parsed::act("status"),
            Self::Enable(folder) => Parsed::act("enable").folder(folder),
            Self::Invite => Parsed::act("invite"),
            Self::Join(folder, name, input) => Parsed {
                name,
                ..Parsed::act("join").folder(folder).input(input)
            },
            Self::JoinConfirm(input) => Parsed::act("join-confirm").input(input),
            Self::JoinFinish(input) => Parsed::act("join-finish").input(input),
            Self::Approve(input) => Parsed::act("approve").input(input),
            Self::Reject => Parsed::act("reject"),
            Self::Finalize(input) => Parsed::act("finalize").input(input),
            Self::Revoke(target) => Parsed::act("revoke").pos(target),
            Self::Capsule(target) => Parsed::act("capsule").pos(target),
            Self::CapsuleInstall(input) => Parsed::act("capsule-install").input(input),
            Self::PushTarget(url, server_device) => Parsed {
                server_device,
                ..Parsed::act("push-target").pos(url)
            },
            Self::PushClear => Parsed::act("push-clear"),
            Self::MigrateToServer(url, server_device, apply) => Parsed {
                positional: url,
                server_device,
                apply,
                ..Parsed::act("migrate-to-server")
            },
            Self::Leave(handoffs, releases, force) => Parsed {
                handoffs,
                releases,
                force,
                ..Parsed::act("leave")
            },
            Self::LeaveApprove(target) => Parsed::act("leave-approve").pos(target),
            Self::HistoryGrant => Parsed::act("history-grant"),
            Self::Disable => Parsed::act("disable"),
        }
    }
}

impl ExportArgs {
    pub(crate) fn into_parsed(self) -> Parsed {
        Parsed {
            format: self.format,
            kind: self.kind,
            start: self.start,
            end: self.end,
            out: self.out,
            ..Parsed::default()
        }
    }
}

impl UpdateAction {
    pub(crate) fn into_parsed(self, data_dir: Option<PathBuf>) -> Parsed {
        let action = match self {
            Self::Check => "check",
            Self::Apply => "apply",
        };
        Parsed {
            data_dir,
            ..Parsed::act(action)
        }
    }
}

pub(crate) struct Flag<'a> {
    pub(crate) name: &'a str,
    inline: Option<&'a str>,
}

pub(crate) struct Flags<'a> {
    iter: std::slice::Iter<'a, String>,
}

impl<'a> Flags<'a> {
    pub(crate) fn new(args: &'a [String]) -> Self {
        Self { iter: args.iter() }
    }

    pub(crate) fn next(&mut self) -> Option<Flag<'a>> {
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

    pub(crate) fn value(&mut self, flag: &Flag<'_>) -> Result<String, ()> {
        flag.inline
            .map(str::to_owned)
            .or_else(|| self.iter.next().cloned())
            .ok_or(())
    }

    pub(crate) fn path(&mut self, flag: &Flag<'_>) -> Result<PathBuf, ()> {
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
        [cmd, rest @ ..] if cmd == "doctor" => return Ok(Command::Doctor(rest.to_vec())),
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
        _ => Err(()),
    }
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
