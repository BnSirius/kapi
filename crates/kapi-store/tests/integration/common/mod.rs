//! Shared fixtures. Everything is synthetic; the real OS keyring is never reachable
//! because `KeyringBackend` has no default implementation.
#![allow(dead_code)]
pub mod golden;
pub mod reference;

use kapi_crypto::Secret;
use kapi_store::{KdfParams, KeyringBackend, Result, Vault};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub const PASSWORD: &str = "synthetic-password-1";
pub const NEW_PASSWORD: &str = "synthetic-password-2";
pub const TEST_KDF: KdfParams = KdfParams {
    opslimit: 1,
    memlimit: 8192,
};

#[derive(Default)]
pub struct MemoryKeyring(pub Mutex<HashMap<(String, String), String>>);
impl MemoryKeyring {
    pub fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }
    pub fn set_password_for_test(&self, service: &str, username: &str, password: &str) {
        self.set_password(service, username, password).unwrap();
    }
    pub fn only_value(&self) -> String {
        self.0.lock().unwrap().values().next().unwrap().clone()
    }
}
impl KeyringBackend for MemoryKeyring {
    fn get_password(&self, service: &str, username: &str) -> Result<Option<Secret<String>>> {
        let map = self.0.lock().unwrap();
        Ok(map
            .get(&(service.into(), username.into()))
            .cloned()
            .map(Secret::new))
    }
    fn set_password(&self, service: &str, username: &str, password: &str) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .insert((service.into(), username.into()), password.into());
        Ok(())
    }
    fn delete_password(&self, service: &str, username: &str) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .remove(&(service.into(), username.into()));
        Ok(())
    }
}

pub fn create(directory: &Path) -> (Arc<Vault>, Secret<String>) {
    Vault::create(directory, PASSWORD, TEST_KDF).unwrap()
}

/// R1 created migration 1 by hand here. `Database::open` now owns all migrations
/// (R2), so tests that still call this get the full v11 schema from `open` and this
/// is intentionally a no-op, kept so the R1 tests read unchanged.
pub fn bootstrap(_db: &kapi_store::Database) {}

/// Returns one preset value, as if the keyring held it; stores nothing.
pub struct FixedKeyring(pub String);
impl KeyringBackend for FixedKeyring {
    fn get_password(&self, _: &str, _: &str) -> Result<Option<Secret<String>>> {
        Ok(Some(Secret::new(self.0.clone())))
    }
    fn set_password(&self, _: &str, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}
