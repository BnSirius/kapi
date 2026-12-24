//! K36: "tek tık girişi". A paired computer may sign in to the VDS panel without typing the
//! password; the VDS keeps one *grant* per device (table `panel_grants`).
//!
//! * The grant secret (32 random bytes, base64url) is returned ONCE at enrolment and lives only
//!   in the computer's OS keyring; this table stores a domain-separated SHA-256 digest of it
//!   (the secret is 256 bits of randomness, like an API token; the vault is encrypted at rest).
//! * One active grant per device: enrolling again replaces the old one.
//! * A grant expires after [`IDLE_SECONDS`] (90 days) WITHOUT use; every successful redemption
//!   renews it (`last_used_at`).
//! * Never exported (see `export::POLICY`), forgotten when the group is left
//!   (`sync_leave::WIPE`). A revoked device's grants are removed by the API layer
//!   ([`retain_devices`]); the grant is also refused while the device is not active.
//!
//! Time is passed in (`now`), so tests need no clock.
use crate::{Conn, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use kapi_model::Utc;
use rusqlite::params;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// A grant unused for this long is dead (90 days).
pub const IDLE_SECONDS: i64 = 90 * 86_400;
const DOMAIN: &[u8] = b"kapi-panel-grant-secret-v1\0";

/// A listed grant. No secret, no digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub id: String,
    pub device_id: String,
    pub created_at: Utc,
    pub last_used_at: Utc,
}

impl Grant {
    /// When the grant dies if it is not used again.
    pub fn expires_at(&self) -> Utc {
        Utc::from_micros(
            self.last_used_at
                .micros()
                .saturating_add(IDLE_SECONDS * 1_000_000),
        )
        .unwrap_or(Utc::MAX)
    }
}

/// Result of presenting a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Redeemed {
    /// Accepted; `last_used_at` is renewed.
    Valid { id: String },
    /// No grant for the device, or the secret does not match.
    Unknown,
    /// The grant was idle for 90 days (it has been deleted).
    Expired,
}

fn digest(secret: &str) -> String {
    hex::encode(Sha256::digest([DOMAIN, secret.as_bytes()].concat()))
}

fn grant(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String, String, String)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
}

fn parsed(row: (String, String, String, String)) -> Result<Grant> {
    Ok(Grant {
        id: row.0,
        device_id: row.1,
        created_at: Utc::parse(&row.2)?,
        last_used_at: Utc::parse(&row.3)?,
    })
}

/// Creates (or replaces) the device's grant and returns its id and secret.
pub fn enroll(c: &Conn<'_>, device_id: &str, now: Utc) -> Result<(String, String)> {
    let (id, secret, _) = enroll_replacing(c, device_id, now)?;
    Ok((id, secret))
}

/// Creates the device's grant and returns its id, secret and any replaced grant id.
pub fn enroll_replacing(
    c: &Conn<'_>,
    device_id: &str,
    now: Utc,
) -> Result<(String, String, Option<String>)> {
    let secret = URL_SAFE_NO_PAD.encode(kapi_crypto::random_bytes::<32>()?);
    let id = crate::new_id()?;
    let replaced = revoke_device(c, device_id)?;
    c.execute(
        "INSERT INTO panel_grants (id, device_id, secret_hash, created_at, last_used_at) \
         VALUES (?, ?, ?, ?, ?)",
        params![
            id,
            device_id,
            digest(&secret),
            now.timestamp(),
            now.timestamp()
        ],
    )?;
    Ok((id, secret, replaced))
}

/// Checks `secret` against the device's grant and, when valid, renews it.
pub fn redeem(c: &Conn<'_>, device_id: &str, secret: &str, now: Utc) -> Result<Redeemed> {
    let row = c.one(
        "SELECT id, secret_hash, last_used_at, created_at FROM panel_grants WHERE device_id = ?",
        [device_id],
        grant,
    )?;
    let Some((id, stored, used, _)) = row else {
        return Ok(Redeemed::Unknown);
    };
    if !bool::from(stored.as_bytes().ct_eq(digest(secret).as_bytes())) {
        return Ok(Redeemed::Unknown);
    }
    let used = Utc::parse(&used)?;
    if now.micros_since(used) >= IDLE_SECONDS * 1_000_000 {
        c.execute("DELETE FROM panel_grants WHERE id = ?", [id.as_str()])?;
        return Ok(Redeemed::Expired);
    }
    c.execute(
        "UPDATE panel_grants SET last_used_at = ? WHERE id = ?",
        params![now.timestamp(), id],
    )?;
    Ok(Redeemed::Valid { id })
}

/// Every live grant (idle ones are deleted first), newest first.
pub fn list(c: &Conn<'_>, now: Utc) -> Result<Vec<Grant>> {
    purge_idle(c, now)?;
    c.all(
        "SELECT id, device_id, created_at, last_used_at FROM panel_grants \
         ORDER BY created_at DESC, id",
        [],
        grant,
    )?
    .into_iter()
    .map(parsed)
    .collect()
}

/// Deletes grants idle for 90 days.
pub fn purge_idle(c: &Conn<'_>, now: Utc) -> Result<usize> {
    let cutoff =
        Utc::from_micros(now.micros().saturating_sub(IDLE_SECONDS * 1_000_000)).unwrap_or(Utc::MIN);
    c.execute(
        "DELETE FROM panel_grants WHERE last_used_at <= ?",
        [cutoff.timestamp()],
    )
}

/// Revokes one grant by id; `true` when it existed.
pub fn revoke(c: &Conn<'_>, id: &str) -> Result<bool> {
    Ok(c.execute("DELETE FROM panel_grants WHERE id = ?", [id])? > 0)
}

/// Deletes the device's grant (revocation, leaving) and returns its id, if any.
pub fn revoke_device(c: &Conn<'_>, device_id: &str) -> Result<Option<String>> {
    c.one(
        "DELETE FROM panel_grants WHERE device_id = ? RETURNING id",
        [device_id],
        |r| r.get(0),
    )
}

/// Keeps only the grants of `active` devices (the control chain's active members); returns how
/// many were removed. Called with the current trust before a grant is used or listed.
pub fn retain_devices(c: &Conn<'_>, active: &[String]) -> Result<usize> {
    let mut removed = 0;
    for device in c.all("SELECT device_id FROM panel_grants", [], |r| {
        r.get::<_, String>(0)
    })? {
        if !active.contains(&device) {
            removed += usize::from(revoke_device(c, &device)?.is_some());
        }
    }
    Ok(removed)
}

/// Whether a grant with this id still exists (a one-click session ends when its grant does).
pub fn exists(c: &Conn<'_>, id: &str) -> Result<bool> {
    Ok(
        c.one("SELECT 1 FROM panel_grants WHERE id = ?", [id], |_| Ok(()))?
            .is_some(),
    )
}

/// Computer side (the desktop core, not the VDS): the vault setting that says "the keyring holds
/// a panel grant for this VDS". It carries no secret; it only lets `GET /v1/vds` answer
/// `panel_grant` without asking the OS keyring (a slow, possibly prompting call under the vault
/// mutex). Per device, never exported, forgotten when the group is left.
pub const LOCAL_KEY: &str = "vds.panel_grant";

pub fn local_mark(c: &Conn<'_>, server_device_id: &str, now: Utc) -> Result<()> {
    c.put_setting_json(
        LOCAL_KEY,
        &serde_json::json!({"server_device_id": server_device_id, "at": now.timestamp()}),
    )
}

pub fn local_clear(c: &Conn<'_>) -> Result<()> {
    c.execute("DELETE FROM settings WHERE key = ?", [LOCAL_KEY])?;
    Ok(())
}

/// A grant for exactly this VDS was stored on this computer.
pub fn local_present(c: &Conn<'_>, server_device_id: &str) -> Result<bool> {
    Ok(c.setting_json(LOCAL_KEY)?
        .and_then(|v| v.get("server_device_id")?.as_str().map(str::to_owned))
        .is_some_and(|id| id == server_device_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_is_domain_separated_and_hides_the_secret() {
        let digest = digest("abc");
        assert_eq!(digest.len(), 64);
        assert!(!digest.contains("abc"));
        assert_ne!(digest, hex::encode(Sha256::digest(b"abc")));
    }

    #[test]
    fn expiry_is_ninety_days() {
        assert_eq!(IDLE_SECONDS, 7_776_000);
    }
}
