//! High-entropy bearer credentials; only their SHA-256 digests are persisted.
use crate::ingest::Clock;
use crate::views::resolve_in;
use crate::{Conn, Database, Error, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use kapi_model::{json_text, py_strip, Utc};
use rusqlite::{params, ErrorCode};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::sync::Arc;

/// `scrobble.write` is the narrow ListenBrainz-compatible intake scope (S.3): it is honoured
/// only by `/apis/listenbrainz/*` and, unlike every other scope, is **not** implied by `admin`.
pub const SCROBBLE_WRITE: &str = "scrobble.write";
/// `game_scrobble.write` is the narrow game scrobble intake scope: it is honoured only by
/// `/v1/games/scrobble*` and, unlike every other scope, is **not** implied by `admin`.
pub const GAME_SCROBBLE_WRITE: &str = "game_scrobble.write";
/// Prefix for generic scoped ingest tokens (`ingest:<name>`). Isolated like scrobble scopes
/// and never implied by `admin`.
pub const INGEST_PREFIX: &str = "ingest:";
/// Built-in source names that cannot be claimed by a generic `ingest:<name>` token.
pub const RESERVED_INGEST_NAMES: [&str; 16] = [
    "activitywatch",
    "lastfm",
    "listenbrainz",
    "maloja",
    "koito",
    "trakt",
    "steam",
    "retroachievements",
    "heroic",
    "lutris",
    "game_scrobble",
    "scrobble",
    "hardcover",
    "superproductivity",
    "mpris",
    "jellyfin",
];
pub const SCOPES: [&str; 5] = [
    "admin",
    "read",
    "control",
    SCROBBLE_WRITE,
    GAME_SCROBBLE_WRITE,
];

/// Validates `<name>` against `^[a-z][a-z0-9_-]{1,31}$` and rejects built-in source names.
pub fn is_valid_ingest_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if !(2..=32).contains(&bytes.len()) || !bytes[0].is_ascii_lowercase() {
        return false;
    }
    if !bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
    {
        return false;
    }
    !RESERVED_INGEST_NAMES.contains(&name)
}

/// Parses an `ingest:<name>` scope string, returning `<name>` when valid and non-reserved.
pub fn parse_ingest_scope(scope: &str) -> Option<&str> {
    let name = scope.strip_prefix(INGEST_PREFIX)?;
    is_valid_ingest_name(name).then_some(name)
}

/// Returns `true` if `scope` is either a fixed scope or a valid `ingest:<name>` scope.
pub fn is_valid_scope(scope: &str) -> bool {
    SCOPES.contains(&scope) || parse_ingest_scope(scope).is_some()
}

fn is_isolated_scope(scope: &str) -> bool {
    scope == SCROBBLE_WRITE || scope == GAME_SCROBBLE_WRITE || scope.starts_with(INGEST_PREFIX)
}
const INFO_COLUMNS: &str = "id, name, scopes_json, view, created_at, last_used_at, revoked_at";
const MINUTE_MICROS: i64 = 60_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenInfo {
    pub id: String,
    pub name: String,
    pub scopes: BTreeSet<String>,
    pub view: String,
    pub created_at: Utc,
    pub last_used_at: Option<Utc>,
    pub revoked_at: Option<Utc>,
}
impl TokenInfo {
    pub fn allows(&self, scope: &str) -> bool {
        self.scopes.contains(scope) || self.scopes.contains("admin")
    }
    /// The scope was granted by name; `admin` does not stand in for it.
    pub fn has_explicit(&self, scope: &str) -> bool {
        self.scopes.contains(scope)
    }
    /// If this token holds exactly one valid `ingest:<name>` scope, returns `<name>`.
    /// Never matches `admin` or multi-scope tokens.
    pub fn ingest_source(&self) -> Option<&str> {
        if self.scopes.len() != 1 {
            return None;
        }
        let only = self.scopes.iter().next()?;
        parse_ingest_scope(only)
    }
}

fn info(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<TokenInfo>> {
    let text = |i: usize| row.get::<_, String>(i);
    let optional = |i: usize| row.get::<_, Option<String>>(i);
    let (id, name, scopes, view, created) = (text(0)?, text(1)?, text(2)?, text(3)?, text(4)?);
    let (used, revoked) = (optional(5)?, optional(6)?);
    Ok((|| {
        let scopes: Value = serde_json::from_str(&scopes)?;
        let scopes = scopes
            .as_array()
            .ok_or(Error::Invalid)?
            .iter()
            .map(|s| s.as_str().map(str::to_owned).ok_or(Error::Invalid))
            .collect::<Result<_>>()?;
        let parse = |t: Option<String>| t.map(|t| Utc::parse(&t)).transpose();
        Ok(TokenInfo {
            id,
            name,
            scopes,
            view,
            created_at: Utc::parse(&created)?,
            last_used_at: parse(used)?,
            revoked_at: parse(revoked)?,
        })
    })())
}

fn by_id(c: &Conn<'_>, identity: &str) -> Result<Option<TokenInfo>> {
    c.one(
        &format!("SELECT {INFO_COLUMNS} FROM tokens WHERE id = ?"),
        [identity],
        info,
    )?
    .transpose()
}

type RevokeHook<'a> = Box<dyn Fn(&str) + Send + Sync + 'a>;

pub struct TokenStore<'a> {
    db: &'a Database,
    clock: Clock,
    on_revoke: Option<RevokeHook<'a>>,
}

impl<'a> TokenStore<'a> {
    pub fn new(db: &'a Database) -> Self {
        Self::with_clock(db, Arc::new(Utc::now))
    }
    pub fn with_clock(db: &'a Database, clock: Clock) -> Self {
        Self {
            db,
            clock,
            on_revoke: None,
        }
    }
    pub fn on_revoke(mut self, callback: impl Fn(&str) + Send + Sync + 'a) -> Self {
        self.on_revoke = Some(Box::new(callback));
        self
    }
    fn revoked(&self, identity: &str) {
        if let Some(callback) = &self.on_revoke {
            callback(identity);
        }
    }

    /// Returns the plaintext once; only its digest is stored.
    pub fn create_token(&self, name: &str, scopes: &[&str], view: &str) -> Result<String> {
        let selected: BTreeSet<&str> = scopes.iter().copied().collect();
        let invalid = || Error::Value("Geçersiz token bilgisi".into());
        if py_strip(name).is_empty()
            || name.chars().count() > 200
            || py_strip(view).is_empty()
            || view.chars().count() > 200
            || selected.is_empty()
            || !selected.iter().all(|s| is_valid_scope(s))
            // Narrow intake tokens are pasted into third-party clients/launchers: they must carry
            // nothing else, or that client could read and manage the vault.
            || (selected.iter().any(|s| is_isolated_scope(s)) && selected.len() > 1)
        {
            return Err(invalid());
        }
        let secret = kapi_crypto::random_bytes::<32>()?;
        let plaintext = format!("kapi_{}", URL_SAFE_NO_PAD.encode(secret));
        let digest = hex::encode(Sha256::digest(plaintext.as_bytes()));
        let identity = kapi_crypto::ids::new_device_id()?;
        let failed = || Error::Value("Token oluşturulamadı".into());
        self.db
            .transaction(|c| {
                resolve_in(c, view)?;
                c.execute(
                    "INSERT INTO tokens (id, name, hash, scopes_json, view, created_at) \
                     VALUES (?, ?, ?, ?, ?, ?)",
                    params![
                        identity,
                        name,
                        digest,
                        json_text(&json!(selected))?,
                        view,
                        (self.clock)().timestamp()
                    ],
                )?;
                Ok(())
            })
            .map_err(|e| match e {
                Error::ViewMissing => failed(),
                Error::Database(rusqlite::Error::SqliteFailure(f, _))
                    if f.code == ErrorCode::ConstraintViolation =>
                {
                    failed()
                }
                other => other,
            })?;
        Ok(plaintext)
    }

    pub fn list_tokens(&self) -> Result<Vec<TokenInfo>> {
        self.db.read(|c| {
            c.all(
                &format!("SELECT {INFO_COLUMNS} FROM tokens ORDER BY name"),
                [],
                info,
            )?
            .into_iter()
            .collect()
        })
    }

    /// Names may themselves look like UUIDs: prefer an exact name, and revoke one
    /// credential even if that name equals another token's ID.
    pub fn revoke_token(&self, name_or_id: &str) -> Result<bool> {
        let (identity, changed) = self.db.transaction(|c| {
            let identity = c
                .one("SELECT id FROM tokens WHERE name = ?", [name_or_id], |r| {
                    r.get::<_, String>(0)
                })?
                .unwrap_or_else(|| name_or_id.to_owned());
            let changed = c.execute(
                "UPDATE tokens SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL",
                [(self.clock)().timestamp(), identity.clone()],
            )? > 0;
            Ok((identity, changed))
        })?;
        if changed {
            self.revoked(&identity);
        }
        Ok(changed)
    }

    /// Revoke an exact ID; panel URLs must never resolve ambiguous names.
    pub fn revoke_token_id(&self, identity: &str) -> Result<bool> {
        let changed = self.db.transaction(|c| {
            c.execute(
                "UPDATE tokens SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL",
                [(self.clock)().timestamp(), identity.to_owned()],
            )
        })? > 0;
        if changed {
            self.revoked(identity);
        }
        Ok(changed)
    }

    /// Revalidate an admitted stream without retaining its bearer secret.
    pub fn allows_read(&self, identity: &str) -> Result<bool> {
        self.db.read(|c| {
            let Some(token) = by_id(c, identity)? else {
                return Ok(false);
            };
            if token.revoked_at.is_some() || !token.allows("read") {
                return Ok(false);
            }
            match resolve_in(c, &token.view) {
                Ok(_) => Ok(true),
                Err(Error::ViewMissing) => Ok(false),
                Err(other) => Err(other),
            }
        })
    }

    pub fn read_view(&self, identity: &str) -> Result<Option<String>> {
        self.db.read(|c| {
            Ok(by_id(c, identity)?
                .filter(|t| t.revoked_at.is_none() && t.allows("read"))
                .map(|t| t.view))
        })
    }

    /// Look the bearer up by its SHA-256 digest (never compare plaintext) and refresh
    /// `last_used_at` at most once a minute.
    pub fn authenticate(&self, token: &str) -> Result<Option<TokenInfo>> {
        if token.len() != 48 || !token.starts_with("kapi_") || !token.is_ascii() {
            return Ok(None);
        }
        let digest = hex::encode(Sha256::digest(token.as_bytes()));
        self.db.transaction(|c| {
            let row = c
                .one(
                    &format!("SELECT {INFO_COLUMNS} FROM tokens WHERE hash = ?"),
                    [digest],
                    info,
                )?
                .transpose()?;
            let Some(mut token) = row.filter(|t| t.revoked_at.is_none()) else {
                return Ok(None);
            };
            let current = (self.clock)();
            if token
                .last_used_at
                .is_none_or(|used| current.micros_since(used) >= MINUTE_MICROS)
            {
                c.execute(
                    "UPDATE tokens SET last_used_at = ? WHERE id = ?",
                    [current.timestamp(), token.id.clone()],
                )?;
                token.last_used_at = Some(current);
            }
            Ok(Some(token))
        })
    }
}
