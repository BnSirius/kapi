//! Memory and SQL-backed ranking group accumulators.
use super::names::{group_key, has_tmdb};
use super::{
    by_seconds, ACHIEVEMENTS, ALBUMS, ALL_RANKS, ARTISTS, BOOKS, EPISODES, GAMES, GROUP_BUDGET,
    MOVIES, PROJECTS, SHOWS, TASKS, TRACKS,
};
use crate::{Conn, Error, Result};
use kapi_model::normalize;
use rusqlite::types::Value as Sql;
use rusqlite::{params, params_from_iter};
use serde_json::{json, Map, Value};
use std::cmp::Reverse;
use std::collections::HashMap;

#[derive(Clone)]
struct GroupRow {
    name: String,
    count: i64,
    seconds: Option<i64>,
    estimated: i64,
    id: Option<String>,
    /// Newest contributing event `(effective instant, event id)` of an image kind; stats only.
    image: Option<(String, String)>,
}

impl GroupRow {
    fn new(name: &str, id: Option<&str>) -> Self {
        Self {
            name: name.to_owned(),
            count: 0,
            seconds: None,
            estimated: 0,
            id: id.map(str::to_owned),
            image: None,
        }
    }

    fn merge(&mut self, entry: &GroupEntry<'_>, name: &str, image: Option<(&str, &str)>) {
        if name < self.name.as_str() {
            self.name = name.to_owned();
        }
        self.count += entry.count;
        if let Some(seconds) = entry.seconds {
            self.seconds = Some(self.seconds.unwrap_or(0) + seconds);
        }
        self.estimated += entry.estimated;
        merge_item(entry.kind, &mut self.id, entry.id);
        newer(&mut self.image, image);
    }
}

/// One group contribution folded into [`Groups`] (the reference `_group`, with optional K19
/// `YYYY-MM` monthly partitioning).
pub(super) struct GroupEntry<'a> {
    pub(super) kind: usize,
    /// When `Some("YYYY-MM")`, kept apart per local month (K19 `monthly-top`). `\u{1}` never
    /// occurs in the JSON text of a key, so one month is one contiguous key range.
    pub(super) month: Option<&'a str>,
    pub(super) name: Option<&'a str>,
    pub(super) identity: Option<String>,
    pub(super) count: i64,
    pub(super) seconds: Option<i64>,
    pub(super) estimated: i64,
    pub(super) id: Option<&'a str>,
    pub(super) image: Option<(&'a str, &'a str)>,
}

/// Kinds whose rows may carry `image_event` (poster, cover, game art): `apps`, `domains`,
/// `tasks`, `projects` and `devices` have no picture.
fn has_image(kind: usize) -> bool {
    matches!(
        kind,
        TRACKS | ARTISTS | ALBUMS | MOVIES | SHOWS | BOOKS | GAMES | EPISODES | ACHIEVEMENTS
    )
}

/// The newer of two candidates: later instant, then the greater id (deterministic).
fn newer(old: &mut Option<(String, String)>, new: Option<(&str, &str)>) {
    if let Some((at, id)) = new {
        if old
            .as_ref()
            .is_none_or(|(a, i)| (at, id) > (a.as_str(), i.as_str()))
        {
            *old = Some((at.to_owned(), id.to_owned()));
        }
    }
}

/// Folds `new` into the stored item id of a group: movies/shows keep the smallest TMDB id seen
/// (a title can have several ids only through bad data; the choice stays deterministic), the
/// other kinds keep the first.
fn merge_item(kind: usize, current: &mut Option<String>, new: Option<&str>) {
    let Some(new) = new else { return };
    match current {
        None => *current = Some(new.to_owned()),
        Some(old) if has_tmdb(kind) && new < old.as_str() => *current = Some(new.to_owned()),
        Some(_) => {}
    }
}

#[derive(Default)]
struct MemoryKind {
    rows: Vec<GroupRow>,
    index: HashMap<String, usize>,
}

struct MemoryGroups {
    kinds: Vec<MemoryKind>,
    budget: usize,
}

/// Limits of the encrypted group table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GroupLimits {
    pub(crate) max_groups: i64,
    pub(crate) max_bytes: i64,
}

struct SqlGroups {
    job: String,
    limits: GroupLimits,
    pending: HashMap<(usize, String), GroupRow>,
}

/// Where the groups of the current period accumulate.
pub struct Groups(Store);

enum Store {
    Memory(MemoryGroups),
    Sql(SqlGroups),
}

impl SqlGroups {
    fn flush(&mut self, c: &Conn<'_>) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        for ((kind, key), row) in self.pending.drain() {
            c.execute_cached(
                "INSERT INTO summary_groups VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT(job_id, kind, key) DO UPDATE SET \
                 name = MIN(name, excluded.name), \
                 name_key = CASE WHEN excluded.name < name THEN excluded.name_key ELSE name_key END, \
                 count = count + excluded.count, \
                 seconds = CASE WHEN seconds IS NULL AND excluded.seconds IS NULL THEN NULL \
                 ELSE COALESCE(seconds, 0) + COALESCE(excluded.seconds, 0) END, \
                 estimated = estimated + excluded.estimated, \
                 item_id = CASE WHEN kind IN ('movies', 'shows') AND excluded.item_id < item_id \
                 THEN excluded.item_id ELSE COALESCE(item_id, excluded.item_id) END, \
                 image_event = CASE WHEN excluded.image_event IS NOT NULL AND (image_event IS NULL \
                 OR (excluded.image_at, excluded.image_event) > (image_at, image_event)) \
                 THEN excluded.image_event ELSE image_event END, \
                 image_at = CASE WHEN excluded.image_event IS NOT NULL AND (image_event IS NULL \
                 OR (excluded.image_at, excluded.image_event) > (image_at, image_event)) \
                 THEN excluded.image_at ELSE image_at END",
                params![
                    self.job,
                    ALL_RANKS[kind],
                    key,
                    row.name,
                    normalize(&row.name),
                    row.count,
                    row.seconds,
                    row.estimated,
                    row.id,
                    row.image.as_ref().map(|i| &i.0),
                    row.image.as_ref().map(|i| &i.1),
                ],
            )?;
        }
        let (count, size) = c
            .one(
                "SELECT groups_count, bytes_count FROM summary_work WHERE id = ?",
                [&self.job],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )?
            .ok_or(Error::Invalid)?;
        if count > self.limits.max_groups || size > self.limits.max_bytes {
            return Err(Error::QueryBudget);
        }
        Ok(())
    }
}

impl Groups {
    /// Synchronous path: groups in memory, [`GROUP_BUDGET`] distinct groups.
    pub fn memory() -> Self {
        Groups(Store::Memory(MemoryGroups {
            kinds: (0..ALL_RANKS.len())
                .map(|_| MemoryKind::default())
                .collect(),
            budget: 0,
        }))
    }

    /// Job path: groups of job `job` live in `summary_groups`.
    pub(crate) fn sql(job: &str, limits: GroupLimits) -> Self {
        Groups(Store::Sql(SqlGroups {
            job: job.to_owned(),
            limits,
            pending: HashMap::new(),
        }))
    }

    /// The reference `_group`: blank or non-text names never form a group.
    pub(super) fn record(&mut self, mut entry: GroupEntry<'_>) -> Result<()> {
        let identity = entry.identity.take();
        let Some((name, raw_key)) = group_key(entry.name, identity)? else {
            return Ok(());
        };
        let key = match entry.month {
            Some(month) => format!("{month}\u{1}{raw_key}"),
            None => raw_key,
        };
        let image = entry.image.filter(|_| has_image(entry.kind));
        match &mut self.0 {
            Store::Memory(memory) => {
                let slot = &mut memory.kinds[entry.kind];
                let position = match slot.index.get(&key) {
                    Some(&position) => position,
                    None => {
                        memory.budget += 1;
                        if memory.budget > GROUP_BUDGET {
                            return Err(Error::QueryBudget);
                        }
                        slot.rows.push(GroupRow::new(name, entry.id));
                        slot.index.insert(key, slot.rows.len() - 1);
                        slot.rows.len() - 1
                    }
                };
                slot.rows[position].merge(&entry, name, image);
            }
            Store::Sql(sql) => {
                let row = sql
                    .pending
                    .entry((entry.kind, key))
                    .or_insert_with(|| GroupRow::new(name, entry.id));
                row.merge(&entry, name, image);
            }
        }
        Ok(())
    }

    /// Fold the pending groups into `summary_groups`; budgets are checked after the page.
    pub(super) fn flush(&mut self, c: &Conn<'_>) -> Result<()> {
        match &mut self.0 {
            Store::Memory(_) => Ok(()),
            Store::Sql(sql) => sql.flush(c),
        }
    }

    /// Did `key` of `kind` get counted at least once (`count > 0`)? A span that only reaches into
    /// the period from before leaves a group with a duration but no count.
    pub(super) fn counted(&mut self, c: &Conn<'_>, kind: usize, key: &str) -> Result<bool> {
        match &mut self.0 {
            Store::Memory(memory) => Ok(memory.kinds[kind]
                .index
                .get(key)
                .is_some_and(|&position| memory.kinds[kind].rows[position].count > 0)),
            Store::Sql(sql) => {
                sql.flush(c)?;
                Ok(c.one(
                    "SELECT 1 FROM summary_groups WHERE job_id = ? AND kind = ? AND key = ? \
                     AND count > 0",
                    params![sql.job, ALL_RANKS[kind], key],
                    |r| r.get::<_, i64>(0),
                )?
                .is_some())
            }
        }
    }

    /// Number of groups of `kind` counted at least once.
    pub(super) fn distinct(&mut self, c: &Conn<'_>, kind: usize) -> Result<i64> {
        match &mut self.0 {
            Store::Memory(memory) => Ok(memory.kinds[kind]
                .rows
                .iter()
                .filter(|row| row.count > 0)
                .count() as i64),
            Store::Sql(sql) => {
                sql.flush(c)?;
                Ok(c.one(
                    "SELECT COUNT(*) FROM summary_groups WHERE job_id = ? AND kind = ? \
                     AND count > 0",
                    params![sql.job, ALL_RANKS[kind]],
                    |r| r.get::<_, i64>(0),
                )?
                .unwrap_or(0))
            }
        }
    }

    fn row_json(kind: usize, row: &GroupRow, seconds: Option<Value>) -> Value {
        let mut out = Map::new();
        out.insert("name".into(), json!(row.name));
        out.insert("count".into(), json!(row.count));
        out.insert(
            "seconds".into(),
            seconds.unwrap_or_else(|| json!(row.seconds)),
        );
        out.insert("estimated_count".into(), json!(row.estimated));
        if let Some(id) = &row.id {
            if has_tmdb(kind) {
                // stats rows only: `/v1/summary` never passes an item id for these kinds
                if let Ok(tmdb) = id.parse::<i64>() {
                    out.insert("tmdb_id".into(), json!(tmdb));
                }
            } else {
                out.insert("id".into(), json!(id));
            }
        }
        if let Some((_, event)) = &row.image {
            out.insert("image_event".into(), json!(event));
        }
        Value::Object(out)
    }

    /// The ranked lists of `kinds` (`limit` rows each). Work seconds are milliseconds in storage.
    pub(super) fn rankings(
        &mut self,
        c: &Conn<'_>,
        limit: usize,
        kinds: &[usize],
    ) -> Result<Value> {
        self.rankings_in(c, limit, kinds, None)
    }

    /// [`Self::rankings`] over the groups of one local month (`YYYY-MM`, K19 `monthly-top`).
    pub(super) fn rankings_in(
        &mut self,
        c: &Conn<'_>,
        limit: usize,
        kinds: &[usize],
        month: Option<&str>,
    ) -> Result<Value> {
        let mut result = Map::new();
        match &mut self.0 {
            Store::Memory(memory) => {
                for &kind in kinds {
                    let name = &ALL_RANKS[kind];
                    let slot = &memory.kinds[kind];
                    let mut rows: Vec<&GroupRow> = match month {
                        None => slot.rows.iter().collect(),
                        Some(month) => {
                            let lead = format!("{month}\u{1}");
                            slot.index
                                .iter()
                                .filter(|(key, _)| key.starts_with(&lead))
                                .map(|(_, &at)| &slot.rows[at])
                                .collect()
                        }
                    };
                    rows.sort_by_cached_key(|row| {
                        let metric = if by_seconds(kind) {
                            row.seconds.unwrap_or(0)
                        } else {
                            row.count
                        };
                        (
                            Reverse(metric),
                            normalize(&row.name),
                            row.name.clone(),
                            row.id.clone().unwrap_or_default(),
                        )
                    });
                    let list = rows
                        .into_iter()
                        .take(limit)
                        .map(|row| {
                            let seconds = (kind == TASKS || kind == PROJECTS)
                                .then(|| json!(row.seconds.unwrap_or(0) as f64 / 1000.0));
                            Self::row_json(kind, row, seconds)
                        })
                        .collect();
                    result.insert((*name).to_owned(), Value::Array(list));
                }
            }
            Store::Sql(sql) => {
                // the SQL path reads back what the pages folded in
                sql.flush(c)?;
                for &kind in kinds {
                    let name = &ALL_RANKS[kind];
                    let metric = if by_seconds(kind) {
                        "COALESCE(seconds, 0)"
                    } else {
                        "count"
                    };
                    let mut values =
                        vec![Sql::Text(sql.job.clone()), Sql::Text((*name).to_owned())];
                    let range = match month {
                        Some(month) => {
                            values.push(Sql::Text(format!("{month}\u{1}")));
                            values.push(Sql::Text(format!("{month}\u{2}")));
                            "AND key >= ? AND key < ? "
                        }
                        None => "",
                    };
                    values.push(Sql::Integer(limit as i64));
                    let rows = c.all(
                        &format!(
                            "SELECT name, count, seconds, estimated, item_id, image_at, image_event FROM summary_groups \
                             WHERE job_id = ? AND kind = ? {range}\
                             ORDER BY {metric} DESC, name_key, name, COALESCE(item_id, ''), key LIMIT ?"
                        ),
                        params_from_iter(values),
                        |r| {
                            Ok(GroupRow {
                                name: r.get(0)?,
                                count: r.get(1)?,
                                seconds: r.get(2)?,
                                estimated: r.get(3)?,
                                id: r.get(4)?,
                                image: match (r.get(5)?, r.get(6)?) {
                                    (Some(at), Some(event)) => Some((at, event)),
                                    _ => None,
                                },
                            })
                        },
                    )?;
                    let list = rows
                        .iter()
                        .map(|row| {
                            let seconds = (kind == TASKS || kind == PROJECTS)
                                .then_some(row.seconds)
                                .flatten()
                                .map(|ms| json!(ms as f64 / 1000.0));
                            // seconds None stays null for the rest.
                            Self::row_json(kind, row, seconds)
                        })
                        .collect();
                    result.insert((*name).to_owned(), Value::Array(list));
                }
            }
        }
        Ok(Value::Object(result))
    }
}
