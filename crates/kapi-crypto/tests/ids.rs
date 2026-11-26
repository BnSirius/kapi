//! Layout and ordering tests for the UUIDv7 generator; they do not depend on the clock.
use kapi_crypto::ids::{new_device_id, new_id, uuid7, IdGenerator};
use std::collections::HashSet;

fn number(value: &str) -> u128 {
    u128::from_str_radix(&value.replace('-', ""), 16).unwrap()
}

#[test]
fn uuid7_layout_matches_reference() {
    assert_eq!(
        uuid7(1_800_000_000_000, 42),
        "01a3185c-5000-7000-8000-00000000002a"
    );
    for value in [new_id().unwrap(), new_device_id().unwrap()] {
        assert_eq!(value.len(), 36);
        assert_eq!((number(&value) >> 62) & 3, 2, "RFC 4122 variant");
    }
    assert_eq!((number(&new_id().unwrap()) >> 76) & 15, 7);
    assert_eq!((number(&new_device_id().unwrap()) >> 76) & 15, 4);
}

#[test]
fn default_generator_is_ordered() {
    let values: Vec<_> = (0..1000).map(|_| new_id().unwrap()).collect();
    let mut sorted = values.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(values, sorted);
}

#[test]
fn same_millisecond_is_monotonic() {
    let mut generator = IdGenerator::default();
    let values: Vec<_> = (0..1000)
        .map(|_| generator.next_at(1_800_000_000_000, 42))
        .collect();
    let mut sorted = values.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(values, sorted);
    assert!(values.iter().all(|v| number(v) >> 80 == 1_800_000_000_000));
}

#[test]
fn clock_moves_forward_and_back() {
    let mut generator = IdGenerator::default();
    let stamps: Vec<_> = [1_800_000_000_000, 1_800_000_000_001, 1_799_999_999_999]
        .into_iter()
        .map(|ms| number(&generator.next_at(ms, 42)) >> 80)
        .collect();
    assert_eq!(
        stamps,
        [1_800_000_000_000, 1_800_000_000_001, 1_800_000_000_001]
    );
}

#[test]
fn counter_overflow_keeps_version_variant_and_order() {
    let mut generator = IdGenerator::default();
    let mask = (1u128 << 74) - 1;
    let before = generator.next_at(1_800_000_000_000, mask);
    let after = generator.next_at(1_800_000_000_000, 0);
    assert!(after > before);
    assert_eq!(number(&after) >> 80, 1_800_000_000_001);
    assert_eq!((number(&after) >> 76) & 15, 7);
    assert_eq!((number(&after) >> 62) & 3, 2);
}

#[test]
fn concurrent_generation_is_unique() {
    let threads: Vec<_> = (0..8)
        .map(|_| std::thread::spawn(|| (0..250).map(|_| new_id().unwrap()).collect::<Vec<_>>()))
        .collect();
    let all: Vec<_> = threads
        .into_iter()
        .flat_map(|t| t.join().unwrap())
        .collect();
    assert_eq!(all.iter().collect::<HashSet<_>>().len(), 2000);
}

#[test]
fn device_ids_are_random_and_unique() {
    let ids: HashSet<_> = (0..100).map(|_| new_device_id().unwrap()).collect();
    assert_eq!(ids.len(), 100);
}
