use super::*;

fn at(text: &str) -> Utc {
    Utc::parse(text).unwrap()
}

/// A moment after every test period has ended: comparisons are with the whole previous period.
fn later() -> Utc {
    at("9999-12-31T00:00:00Z")
}

fn utc() -> Zone {
    Zone::utc()
}

#[test]
fn iso_weeks_follow_the_standard_including_week_53() {
    // 2026-01-01 is a Thursday: ISO week 1 starts 2025-12-29, and 2026 has 53 weeks.
    let w1 = Period::parse("2026-W01", &utc()).unwrap();
    assert_eq!(w1.start, at("2025-12-29T00:00:00Z"));
    assert_eq!(w1.end, at("2026-01-05T00:00:00Z"));
    let w53 = Period::parse("2026-W53", &utc()).unwrap();
    assert_eq!(w53.start, at("2026-12-28T00:00:00Z"));
    assert!(Period::parse("2025-W53", &utc()).is_err());
    assert!(Period::parse("2026-W00", &utc()).is_err());
    assert!(Period::parse("2026-W54", &utc()).is_err());
    // keys round-trip, also across the year boundary
    assert_eq!(
        Grain::Week.key(at("2027-01-03T10:00:00Z"), &utc()),
        "2026-W53"
    );
    assert_eq!(
        Grain::Week.key(at("2027-01-04T00:00:00Z"), &utc()),
        "2027-W01"
    );
    assert_eq!(
        Grain::Week.key(at("2024-12-30T00:00:00Z"), &utc()),
        "2025-W01"
    );
    // 1970-W01 starts before the epoch and is refused; W02 is the first week
    assert!(Period::parse("1970-W01", &utc()).is_err());
    assert_eq!(
        Period::parse("1970-W02", &utc()).unwrap().start,
        at("1970-01-05T00:00:00Z")
    );
}

#[test]
fn periods_parse_strictly_and_compare_with_their_predecessor() {
    for bad in [
        "",
        "26",
        "20260",
        "2026-1",
        "2026-13",
        "2026-00",
        "2026-02-30",
        "2026-w47",
        "2026/11",
        "2026-11-1",
        " 2026",
        "２０２６",
        "1969",
        "9999",
        "2026-11-19T00",
        "2026-W4",
        "+026-11",
    ] {
        assert!(Period::parse(bad, &utc()).is_err(), "{bad:?}");
    }
    let day = Period::parse("2026-03-01", &utc()).unwrap();
    assert_eq!(day.kind, PeriodKind::Day);
    assert_eq!(day.previous().key.as_deref(), Some("2026-02-28"));
    let month = Period::parse("2024-03", &utc()).unwrap();
    assert_eq!(month.end, at("2024-04-01T00:00:00Z"));
    assert_eq!(month.previous().key.as_deref(), Some("2024-02"));
    assert_eq!(month.previous().end, month.start);
    assert_eq!(
        Period::parse("2026-01", &utc())
            .unwrap()
            .previous()
            .key
            .as_deref(),
        Some("2025-12")
    );
    let year = Period::parse("2024", &utc()).unwrap();
    assert_eq!(year.end, at("2025-01-01T00:00:00Z"));
    assert_eq!(year.previous().key.as_deref(), Some("2023"));
    assert_eq!(
        Period::parse("2026-W01", &utc())
            .unwrap()
            .previous()
            .key
            .as_deref(),
        Some("2025-W52")
    );
    assert_eq!(
        Period::parse("1970", &utc())
            .unwrap()
            .previous()
            .key
            .as_deref(),
        Some("1969")
    );
    assert!(Period::parse("9998", &utc()).is_ok());
    assert!(Period::parse("1970-01-01", &utc()).is_ok());
}

#[test]
fn natural_buckets_and_validation_bounds() {
    let year = StatsQuery::for_period(
        Section::Summary,
        Period::parse("2026", &utc()).unwrap(),
        true,
        10,
        None,
        later(),
    );
    assert_eq!(year.grain, Grain::Month);
    year.validate().unwrap();
    let day = StatsQuery::for_period(
        Section::Music,
        Period::parse("2026-11-19", &utc()).unwrap(),
        false,
        100,
        None,
        later(),
    );
    assert_eq!(day.grain, Grain::Hour);
    day.validate().unwrap();
    let mut over = day.clone();
    over.limit = 101;
    assert!(over.validate().is_err());
    let mut summary = year.clone();
    summary.limit = 21;
    assert!(summary.validate().is_err());
    summary.limit = 0;
    assert!(summary.validate().is_err());
    let mut device = year.clone();
    device.device_id = Some(String::new());
    assert!(device.validate().is_err());
    // 401 daily buckets are refused, 400 are fine, misaligned weeks are refused
    let range = |a: &str, b: &str, grain| {
        let mut q = StatsQuery::for_period(
            Section::Series,
            Period::range(a, b, &utc()).unwrap(),
            false,
            1,
            None,
            later(),
        );
        q.grain = grain;
        q.validate()
    };
    assert!(range("2025-01-01", "2026-02-06", Grain::Day).is_err());
    assert!(range("2025-01-01", "2026-02-05", Grain::Day).is_ok());
    assert!(range("2026-11-02", "2026-11-23", Grain::Week).is_ok());
    assert!(range("2026-11-03", "2026-11-23", Grain::Week).is_err());
    assert!(range("2026-01-15", "2026-03-01", Grain::Month).is_err());
    assert!(range("2026-01-01", "2026-03-01", Grain::Month).is_ok());
    assert!(Period::range("2026-02-01", "2026-02-01", &utc()).is_err());
    assert!(Period::range("2026-02-02", "2026-02-01", &utc()).is_err());
    assert!(Period::range("1969-12-31", "1970-01-02", &utc()).is_err());
    assert!(Period::range("2026-01-01", "9999-01-02", &utc()).is_err());
    assert!(Period::range("2026-01-01", "9999-01-01", &utc()).is_ok());
}

#[test]
fn wrapped_requests_are_yearly_daily_and_uncompared() {
    let year = Period::parse("2024", &utc()).unwrap();
    let query = StatsQuery::wrapped(year.clone(), None);
    query.validate().unwrap();
    // a leap year has 366 daily buckets, below the 400 bucket bound
    assert_eq!(query.grain, Grain::Day);
    assert_eq!(query.limit, WRAPPED_LIMIT);
    let running = StatsQuery::wrapped(year.clone(), Some(at("2024-06-01T10:00:00Z")));
    running.validate().unwrap();
    assert_ne!(query, running, "the running year is another job");
    for other in ["2024-02", "2024-W05", "2024-02-03"] {
        let period = Period::parse(other, &utc()).unwrap();
        assert!(
            StatsQuery::wrapped(period, None).validate().is_err(),
            "{other}"
        );
    }
    let mut compared = query.clone();
    compared.previous = Some(year.previous());
    assert!(compared.validate().is_err());
    let mut device = query.clone();
    device.device_id = Some("d".to_owned());
    assert!(device.validate().is_err());
    let mut weekly = query;
    weekly.grain = Grain::Week;
    assert!(weekly.validate().is_err());
}

#[test]
fn local_calendars_shift_boundaries_and_keep_dst_days_whole() {
    let Some(berlin) = Zone::parse("Europe/Berlin") else {
        eprintln!("tz database unavailable; skipped");
        return;
    };
    let day = Period::parse("2026-03-29", &berlin).unwrap();
    assert_eq!(day.start, at("2026-03-28T23:00:00Z"));
    assert_eq!(day.end, at("2026-03-29T22:00:00Z"), "23-hour day");
    let prev = Period::parse("2026-03-30", &berlin).unwrap().previous();
    assert_eq!(
        (prev.key.as_deref(), prev.start, prev.end),
        (Some("2026-03-29"), day.start, day.end)
    );
    let fall = Period::parse("2026-10-25", &berlin).unwrap();
    assert_eq!(fall.end.micros_since(fall.start), 25 * 3_600_000_000);
    // weeks, months and years are local too, and chain without gaps
    let week = Period::parse("2026-W13", &berlin).unwrap();
    assert_eq!(week.start, at("2026-03-22T23:00:00Z"));
    assert_eq!(
        week.end,
        at("2026-03-29T22:00:00Z"),
        "the DST week has 167 hours"
    );
    assert_eq!(week.previous().end, week.start);
    let year = Period::parse("2026", &berlin).unwrap();
    assert_eq!(year.start, at("2025-12-31T23:00:00Z"));
    assert_eq!(
        Grain::Month.key(at("2026-03-31T22:30:00Z"), &berlin),
        "2026-04"
    );
    assert_eq!(
        Grain::Week.key(at("2027-01-03T23:30:00Z"), &berlin),
        "2027-W01"
    );
    // grain alignment uses the local midnight, not the UTC one
    let q = StatsQuery::for_period(Section::Summary, year, true, 10, None, later());
    q.validate().unwrap();
    assert!(!Grain::Day.aligned(at("2026-03-29T00:00:00Z"), &berlin));
    assert!(Grain::Day.aligned(at("2026-03-28T23:00:00Z"), &berlin));
}

#[test]
fn running_periods_compare_with_the_same_length_head_of_the_previous_one() {
    let span = |period: &str, now: &str, zone: &Zone| {
        let period = Period::parse(period, zone).unwrap();
        let previous = period.previous_at(at(now));
        (
            previous.start,
            previous.end,
            previous.is_partial_of(&period),
        )
    };
    let z = utc();
    // 9 December: 1-9 November (nine days)
    assert_eq!(
        span("2026-12", "2026-12-09T14:30:00Z", &z),
        (at("2026-11-01T00:00:00Z"), at("2026-11-10T00:00:00Z"), true)
    );
    // the first day of the month still compares one day
    assert_eq!(
        span("2026-12", "2026-12-01T00:00:00Z", &z),
        (at("2026-11-01T00:00:00Z"), at("2026-11-02T00:00:00Z"), true)
    );
    // 31 March: February whole, not partial
    assert_eq!(
        span("2026-03", "2026-03-31T23:59:00Z", &z),
        (
            at("2026-02-01T00:00:00Z"),
            at("2026-03-01T00:00:00Z"),
            false
        )
    );
    // finished and future periods: the whole previous period
    assert_eq!(
        span("2026-11", "2026-12-09T00:00:00Z", &z),
        (
            at("2026-10-01T00:00:00Z"),
            at("2026-11-01T00:00:00Z"),
            false
        )
    );
    assert!(!span("2027-01", "2026-12-09T00:00:00Z", &z).2);
    // week (Wednesday = third day), day (hours), year (days)
    assert_eq!(
        span("2026-W50", "2026-12-09T10:00:00Z", &z),
        (at("2026-11-30T00:00:00Z"), at("2026-12-03T00:00:00Z"), true)
    );
    assert_eq!(
        span("2026-12-09", "2026-12-09T14:30:00Z", &z),
        (at("2026-12-08T00:00:00Z"), at("2026-12-08T15:00:00Z"), true)
    );
    assert_eq!(
        span("2026", "2026-12-09T14:30:00Z", &z),
        (at("2025-01-01T00:00:00Z"), at("2025-12-10T00:00:00Z"), true)
    );
    assert!(!span("2026", "2026-12-31T23:00:00Z", &z).2);
    // equal within a day (one job key), different the next day
    let month = Period::parse("2026-12", &z).unwrap();
    assert_eq!(
        month.previous_at(at("2026-12-09T01:00:00Z")),
        month.previous_at(at("2026-12-09T23:00:00Z"))
    );
    // the partial comparison validates, a longer one does not
    let mut q = StatsQuery::for_period(
        Section::Summary,
        month.clone(),
        true,
        10,
        None,
        at("2026-12-09T01:00:00Z"),
    );
    q.validate().unwrap();
    q.previous.as_mut().unwrap().end = at("2026-12-02T00:00:00Z");
    assert!(q.validate().is_err());
}

#[test]
fn running_periods_use_the_local_day_for_the_elapsed_span() {
    let Some(berlin) = Zone::parse("Europe/Berlin") else {
        eprintln!("tz database unavailable; skipped");
        return;
    };
    // 2026-12-08T23:30Z is already 9 December in Berlin: nine local days
    let month = Period::parse("2026-12", &berlin).unwrap();
    let previous = month.previous_at(at("2026-12-08T23:30:00Z"));
    assert_eq!(previous.start, at("2026-10-31T23:00:00Z"));
    assert_eq!(previous.end, at("2026-11-09T23:00:00Z"));
    // 2026-12-08T22:30Z is still the 8th: eight days
    assert_eq!(
        month.previous_at(at("2026-12-08T22:30:00Z")).end,
        at("2026-11-08T23:00:00Z")
    );
}
