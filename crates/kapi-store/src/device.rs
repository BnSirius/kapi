//! Persistent identity and display name of this database's local device.
use crate::{Conn, Database, Error, Result};
use kapi_model::{py_len, py_strip};
use serde_json::{json, Value};

fn bad_name() -> Error {
    Error::Value("Geçersiz cihaz adı".into())
}

/// The stored identity; migration 11 guarantees it exists after `Database::open`.
pub fn device_id_in(c: &Conn<'_>) -> Result<String> {
    match c.setting_json("device_id")? {
        Some(Value::String(id)) => Ok(id),
        _ => Err(Error::Value("Cihaz kimliği bulunamadı".into())),
    }
}

/// `device_id(db)`: reads the identity, creating it when absent.
pub fn device_id(db: &Database) -> Result<String> {
    if let Some(id) = db.read(|c| c.setting_json("device_id"))? {
        return id.as_str().map(str::to_owned).ok_or(Error::Invalid);
    }
    db.transaction(|c| {
        if let Some(id) = c.setting_json("device_id")? {
            return id.as_str().map(str::to_owned).ok_or(Error::Invalid);
        }
        let identity = kapi_crypto::ids::new_device_id()?;
        c.execute(
            "INSERT INTO settings (key, value_json) VALUES (?, ?)",
            ["device_id", &serde_json::to_string(&identity)?],
        )?;
        Ok(identity)
    })
}

/// NFKC + strip; 1–48 characters of letters, digits and ` -_.()`.
pub fn validate_name(value: &str) -> Result<String> {
    if py_len(value) > 192 {
        return Err(bad_name());
    }
    let nfkc = kapi_model::nfkc(value);
    let name = py_strip(&nfkc);
    if !(1..=48).contains(&py_len(name))
        || name
            .chars()
            .any(|c| !(c.is_alphanumeric() || " -_.()".contains(c)))
    {
        return Err(bad_name());
    }
    Ok(name.to_owned())
}

/// Stored display name for `identity`, or `None` when the device is unknown.
pub fn lookup_device_name_in(c: &Conn<'_>, identity: &str) -> Result<Option<String>> {
    c.one("SELECT name FROM devices WHERE id = ?", [identity], |r| {
        r.get::<_, String>(0)
    })
}

/// Stored display name for `identity`, or `None` when the device is unknown.
pub fn lookup_device_name(db: &Database, identity: &str) -> Result<Option<String>> {
    db.read(|c| lookup_device_name_in(c, identity))
}

pub fn device_name_in(c: &Conn<'_>, identity: &str) -> Result<String> {
    Ok(lookup_device_name_in(c, identity)?.unwrap_or_else(|| "Cihaz".into()))
}

pub fn device_name(db: &Database, identity: &str) -> Result<String> {
    db.read(|c| device_name_in(c, identity))
}

/// Rename this device; returns `{"id", "name"}`.
pub fn rename_device(db: &Database, name: &str) -> Result<Value> {
    let name = validate_name(name)?;
    let identity = device_id(db)?;
    db.transaction(|c| {
        c.execute(
            "UPDATE devices SET name = ? WHERE id = ?",
            [&name, &identity],
        )?;
        if let Some(sync) = crate::sync_hooks::Emitter::open(c, kapi_model::Utc::now())? {
            sync.device_rename(c, &name)?;
        }
        c.execute(
            "UPDATE summary_revision SET revision = revision + 1 WHERE id = 1",
            [],
        )?;
        Ok(())
    })?;
    Ok(json!({"id": identity, "name": name}))
}

/// Device filter validation: 1–128 characters, no control/format/private-use characters.
///
/// The reference rejects every Unicode `C*` category; Rust has no general-category table, so
/// control (Cc), the format (Cf) and private-use (Co) characters are covered explicitly.
/// Unassigned code points (Cn) are not rejected — see the R2 report.
pub fn validate_filter(value: Option<&str>) -> Result<()> {
    let Some(value) = value else { return Ok(()) };
    if !(1..=128).contains(&py_len(value)) || value.chars().any(is_other_category) {
        return Err(Error::Value("Geçersiz cihaz kimliği".into()));
    }
    Ok(())
}

fn is_other_category(c: char) -> bool {
    let code = c as u32;
    c.is_control()
        || matches!(code,
            0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x890..=0x891 | 0x8E2 | 0x180E
            | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF
            | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F
            | 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD)
}
