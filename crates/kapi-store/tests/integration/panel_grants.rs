//! K36: the VDS-side grant table. Synthetic vault, injected times.
use crate::common;
use common::golden::storage;
use kapi_model::Utc;
use kapi_store::panel_grants::{self as grants, Redeemed, IDLE_SECONDS};

const ME: &str = "00000000-0000-4000-8000-000000000001";
const DEV_A: &str = "00000000-0000-4000-8000-0000000000aa";
const DEV_B: &str = "00000000-0000-4000-8000-0000000000bb";

fn at(seconds: i64) -> Utc {
    Utc::from_unix_seconds(1_800_000_000 + seconds).unwrap()
}

#[test]
fn enroll_stores_only_a_digest_and_replaces_per_device() {
    let s = storage(ME);
    let (first_id, first) =
        s.db.transaction(|c| grants::enroll(c, DEV_A, at(0)))
            .unwrap();
    let stored: String =
        s.db.query_row("SELECT secret_hash FROM panel_grants", [], |r| r.get(0))
            .unwrap();
    assert_eq!(stored.len(), 64);
    assert!(!stored.contains(&first));
    let (second_id, second) =
        s.db.transaction(|c| grants::enroll(c, DEV_A, at(5)))
            .unwrap();
    assert_ne!(first_id, second_id);
    assert_ne!(first, second);
    let n: i64 =
        s.db.query_row("SELECT COUNT(*) FROM panel_grants", [], |r| r.get(0))
            .unwrap();
    assert_eq!(n, 1);
    // the replaced secret is dead
    assert_eq!(
        s.db.transaction(|c| grants::redeem(c, DEV_A, &first, at(10)))
            .unwrap(),
        Redeemed::Unknown
    );
    assert!(matches!(
        s.db.transaction(|c| grants::redeem(c, DEV_A, &second, at(10)))
            .unwrap(),
        Redeemed::Valid { .. }
    ));
}

#[test]
fn wrong_secret_or_device_is_unknown_and_does_not_renew() {
    let s = storage(ME);
    let (_, secret) =
        s.db.transaction(|c| grants::enroll(c, DEV_A, at(0)))
            .unwrap();
    for (device, secret) in [(DEV_A, "x"), (DEV_B, secret.as_str()), (DEV_A, "")] {
        assert_eq!(
            s.db.transaction(|c| grants::redeem(c, device, secret, at(100)))
                .unwrap(),
            Redeemed::Unknown
        );
    }
    let list = s.db.read(|c| grants::list(c, at(100))).unwrap();
    assert_eq!(list[0].last_used_at, at(0));
}

#[test]
fn ninety_days_idle_expires_and_use_renews() {
    let s = storage(ME);
    let (_, secret) =
        s.db.transaction(|c| grants::enroll(c, DEV_A, at(0)))
            .unwrap();
    // 89 days later: valid, and renewed
    let day = 86_400;
    assert!(matches!(
        s.db.transaction(|c| grants::redeem(c, DEV_A, &secret, at(89 * day)))
            .unwrap(),
        Redeemed::Valid { .. }
    ));
    // 89 days after the renewal (178 days after enrolment): still valid
    assert!(matches!(
        s.db.transaction(|c| grants::redeem(c, DEV_A, &secret, at(178 * day)))
            .unwrap(),
        Redeemed::Valid { .. }
    ));
    let list = s.db.read(|c| grants::list(c, at(178 * day))).unwrap();
    assert_eq!(list[0].expires_at(), at(178 * day + IDLE_SECONDS));
    // exactly 90 days idle: dead, and the row is gone
    assert_eq!(
        s.db.transaction(|c| grants::redeem(c, DEV_A, &secret, at(178 * day + IDLE_SECONDS)))
            .unwrap(),
        Redeemed::Expired
    );
    assert!(s.db.read(|c| grants::list(c, at(0))).unwrap().is_empty());
}

#[test]
fn listing_drops_idle_grants_and_revocation_removes_one() {
    let s = storage(ME);
    let (a, _) =
        s.db.transaction(|c| grants::enroll(c, DEV_A, at(0)))
            .unwrap();
    s.db.transaction(|c| grants::enroll(c, DEV_B, at(IDLE_SECONDS - 10)))
        .unwrap();
    let list =
        s.db.transaction(|c| grants::list(c, at(IDLE_SECONDS)))
            .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].device_id, DEV_B);
    assert!(!s.db.transaction(|c| grants::revoke(c, &a)).unwrap());
    let b = list[0].id.clone();
    assert!(s.db.transaction(|c| grants::revoke(c, &b)).unwrap());
    assert!(!s.db.transaction(|c| grants::revoke(c, &b)).unwrap());
}

#[test]
fn retain_devices_removes_grants_of_devices_that_are_no_longer_active() {
    let s = storage(ME);
    s.db.transaction(|c| grants::enroll(c, DEV_A, at(0)))
        .unwrap();
    s.db.transaction(|c| grants::enroll(c, DEV_B, at(0)))
        .unwrap();
    let removed =
        s.db.transaction(|c| grants::retain_devices(c, &[DEV_A.to_owned()]))
            .unwrap();
    assert_eq!(removed, 1);
    let left = s.db.read(|c| grants::list(c, at(1))).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].device_id, DEV_A);
}
