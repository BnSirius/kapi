//! Migrations 1–11, byte-for-byte, plus
//! the Rust-native migration 12 (sync outbox foundation, docs/SENKRON-PROTOKOL.md §10.3) and the Rust-native
//! migration 13 (importer state, §6/§10.3), migration 14 (persistent trust and keys, §2.1–§2.4) and
//! migration 15 (device pairing state, §2.3) and later additive migrations (see the comments below).
//!
//! Index + 1 is the version. Never edit an applied migration; append a new one.
//! `tests/db_compat.rs` compares migrations 1–11 with the reference source of truth;
//! migration 12 has no reference twin (step 5.3 onwards is Rust-only).

pub const MIGRATIONS: &[&[&str]] = &[
    &[
        r##"CREATE TABLE schema_version (version INTEGER NOT NULL PRIMARY KEY CHECK (version > 0))"##,
        r##"CREATE TABLE settings (key TEXT PRIMARY KEY NOT NULL, value_json TEXT NOT NULL)"##,
        r##"CREATE TABLE secrets (name TEXT PRIMARY KEY NOT NULL, nonce BLOB NOT NULL, ciphertext BLOB NOT NULL, updated_at TEXT NOT NULL)"##,
    ],
    &[
        r##"CREATE TABLE events (id TEXT PRIMARY KEY NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('span', 'instant')), type TEXT NOT NULL, source TEXT NOT NULL, device_id TEXT NOT NULL, dedup_key TEXT UNIQUE NOT NULL, content_key TEXT NOT NULL, title TEXT NOT NULL, subtitle TEXT, started_at TEXT NOT NULL, duration_s INTEGER, ended_at TEXT, meta_json TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, CHECK ((kind = 'span' AND duration_s IS NOT NULL AND duration_s >= 0 AND ended_at IS NOT NULL) OR (kind = 'instant' AND duration_s IS NULL AND ended_at IS NULL)))"##,
        r##"CREATE INDEX events_time ON events (started_at DESC, id DESC)"##,
        r##"CREATE INDEX events_type_time ON events (type, started_at DESC)"##,
        r##"CREATE INDEX events_source ON events (source)"##,
        r##"CREATE TABLE usage_hours (hour TEXT NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('app', 'domain')), name_key TEXT NOT NULL, name TEXT NOT NULL, device_id TEXT NOT NULL, seconds INTEGER NOT NULL CHECK (seconds BETWEEN 0 AND 3600), updated_at TEXT NOT NULL, PRIMARY KEY (hour, kind, name_key, device_id))"##,
        r##"CREATE TABLE now_state (slot TEXT PRIMARY KEY NOT NULL CHECK (slot IN ('listening', 'watching', 'app', 'game')), source TEXT NOT NULL, payload_json TEXT NOT NULL, updated_at TEXT NOT NULL)"##,
        r##"CREATE TABLE store_rules (id INTEGER PRIMARY KEY, field TEXT NOT NULL CHECK (field IN ('artist', 'title', 'show', 'app', 'domain', 'game')), value_key TEXT NOT NULL, created_at TEXT NOT NULL, UNIQUE (field, value_key))"##,
    ],
    &[
        r##"CREATE TABLE tokens (id TEXT PRIMARY KEY NOT NULL, name TEXT UNIQUE NOT NULL, hash TEXT UNIQUE NOT NULL, scopes_json TEXT NOT NULL, view TEXT NOT NULL DEFAULT 'owner', created_at TEXT NOT NULL, last_used_at TEXT, revoked_at TEXT)"##,
    ],
    &[
        r##"CREATE TABLE pause_intervals (id INTEGER PRIMARY KEY, started_at TEXT NOT NULL, ended_at TEXT, CHECK (ended_at IS NULL OR ended_at >= started_at))"##,
        r##"CREATE INDEX pause_intervals_time ON pause_intervals (started_at, ended_at)"##,
    ],
    &[
        r##"CREATE TABLE source_snapshots (source TEXT NOT NULL, kind TEXT NOT NULL, item_key TEXT NOT NULL, payload_json TEXT NOT NULL, generation TEXT NOT NULL, PRIMARY KEY (source, kind, item_key))"##,
    ],
    &[
        r##"CREATE TABLE views (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, event_types_json TEXT NOT NULL, now_slots_json TEXT NOT NULL, usage_kinds_json TEXT NOT NULL, enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)), builtin INTEGER NOT NULL CHECK (builtin IN (0, 1)), revision INTEGER NOT NULL DEFAULT 1)"##,
        r##"CREATE TABLE view_rules (view_id TEXT NOT NULL REFERENCES views(id) ON DELETE CASCADE, field TEXT NOT NULL CHECK (field IN ('artist', 'title', 'show', 'app', 'domain', 'game')), value_key TEXT NOT NULL, PRIMARY KEY (view_id, field, value_key))"##,
        r##"INSERT INTO views VALUES ('owner', 'Owner', '["listen","watch","read","game","achievement","rating"]', '["listening","watching","app","game"]', '["app","domain"]', 1, 1, 1)"##,
        r##"INSERT INTO views VALUES ('public', 'Public', '["listen","watch","read","rating"]', '["listening","watching"]', '[]', 0, 1, 1)"##,
        r##"CREATE INDEX tokens_view_active ON tokens (view, revoked_at)"##,
    ],
    &[
        r##"CREATE TABLE media_cache (content_id TEXT PRIMARY KEY NOT NULL, metadata_json TEXT NOT NULL CHECK (length(metadata_json) <= 8192), image BLOB CHECK (length(image) <= 524288), width INTEGER, height INTEGER, retry_at REAL NOT NULL DEFAULT 0, CHECK ((image IS NULL AND width IS NULL AND height IS NULL) OR (image IS NOT NULL AND width BETWEEN 1 AND 1000 AND height BETWEEN 1 AND 1000)))"##,
    ],
    &[
        r##"CREATE INDEX events_span_end ON events (ended_at, id) WHERE ended_at IS NOT NULL"##,
        r##"CREATE INDEX events_book_finished ON events (json_extract(meta_json, '$.source_finished_at'), id) WHERE source = 'hardcover' AND type = 'read'"##,
    ],
    &[
        r##"UPDATE views SET event_types_json = json_insert(event_types_json, '$[#]', 'work') WHERE id = 'owner' AND NOT EXISTS (SELECT 1 FROM json_each(event_types_json) WHERE value = 'work')"##,
        r##"CREATE INDEX snapshots_workday_day ON source_snapshots (json_extract(payload_json, '$.day'), item_key) WHERE source = 'superproductivity' AND kind = 'workday'"##,
    ],
    &[
        r##"CREATE TABLE summary_revision (id INTEGER PRIMARY KEY CHECK (id = 1), revision INTEGER NOT NULL)"##,
        r##"INSERT INTO summary_revision VALUES (1, 0)"##,
        r##"CREATE TABLE summary_work (id TEXT PRIMARY KEY, groups_count INTEGER NOT NULL DEFAULT 0, bytes_count INTEGER NOT NULL DEFAULT 0)"##,
        r##"CREATE TABLE summary_groups (job_id TEXT NOT NULL REFERENCES summary_work(id) ON DELETE CASCADE, kind TEXT NOT NULL, key TEXT NOT NULL, name TEXT NOT NULL, name_key TEXT NOT NULL, count INTEGER NOT NULL, seconds INTEGER, estimated INTEGER NOT NULL, item_id TEXT, PRIMARY KEY (job_id, kind, key))"##,
        r##"CREATE TRIGGER summary_group_insert AFTER INSERT ON summary_groups BEGIN UPDATE summary_work SET groups_count = groups_count + 1, bytes_count = bytes_count + length(CAST(NEW.key AS BLOB)) + length(CAST(NEW.name AS BLOB)) + length(CAST(NEW.name_key AS BLOB)) + 128 WHERE id = NEW.job_id; END"##,
        r##"CREATE TRIGGER summary_group_update AFTER UPDATE ON summary_groups BEGIN UPDATE summary_work SET bytes_count = bytes_count + length(CAST(NEW.name AS BLOB)) + length(CAST(NEW.name_key AS BLOB)) - length(CAST(OLD.name AS BLOB)) - length(CAST(OLD.name_key AS BLOB)) WHERE id = NEW.job_id; END"##,
        r##"CREATE TRIGGER summary_events_insert AFTER INSERT ON events BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_events_update AFTER UPDATE ON events BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_events_delete AFTER DELETE ON events BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_usage_hours_insert AFTER INSERT ON usage_hours BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_usage_hours_update AFTER UPDATE ON usage_hours BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_usage_hours_delete AFTER DELETE ON usage_hours BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_source_snapshots_insert AFTER INSERT ON source_snapshots BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_source_snapshots_update AFTER UPDATE ON source_snapshots BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_source_snapshots_delete AFTER DELETE ON source_snapshots BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_pause_intervals_insert AFTER INSERT ON pause_intervals BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_pause_intervals_update AFTER UPDATE ON pause_intervals BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_pause_intervals_delete AFTER DELETE ON pause_intervals BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_store_rules_insert AFTER INSERT ON store_rules BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_store_rules_update AFTER UPDATE ON store_rules BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_store_rules_delete AFTER DELETE ON store_rules BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_views_insert AFTER INSERT ON views BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_views_update AFTER UPDATE ON views BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_views_delete AFTER DELETE ON views BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_view_rules_insert AFTER INSERT ON view_rules BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_view_rules_update AFTER UPDATE ON view_rules BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER summary_view_rules_delete AFTER DELETE ON view_rules BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
    ],
    &[
        r##"CREATE TABLE devices (id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 48))"##,
        r##"INSERT INTO devices SELECT json_extract(value_json, '$'), 'Bu cihaz' FROM settings WHERE key = 'device_id'"##,
        r##"INSERT OR IGNORE INTO devices SELECT DISTINCT device_id, 'Cihaz' FROM events"##,
        r##"INSERT OR IGNORE INTO devices SELECT DISTINCT device_id, 'Cihaz' FROM usage_hours"##,
        r##"ALTER TABLE source_snapshots ADD COLUMN device_id TEXT NOT NULL DEFAULT ''"##,
        r##"UPDATE source_snapshots SET device_id = (SELECT json_extract(value_json, '$') FROM settings WHERE key = 'device_id')"##,
        r##"CREATE TRIGGER snapshot_device_insert AFTER INSERT ON source_snapshots WHEN NEW.device_id = '' BEGIN UPDATE source_snapshots SET device_id = (SELECT json_extract(value_json, '$') FROM settings WHERE key = 'device_id') WHERE source = NEW.source AND kind = NEW.kind AND item_key = NEW.item_key; END"##,
        r##"CREATE TABLE source_owners (source TEXT PRIMARY KEY NOT NULL, owner TEXT, generation INTEGER NOT NULL DEFAULT 0 CHECK (generation >= 0))"##,
        r##"INSERT INTO source_owners SELECT 'activitywatch', id, 0 FROM devices WHERE name = 'Bu cihaz'"##,
        r##"INSERT INTO source_owners SELECT 'superproductivity', owner, 0 FROM source_owners"##,
        r##"INSERT INTO source_owners SELECT 'lastfm', owner, 0 FROM source_owners WHERE source = 'activitywatch'"##,
        r##"INSERT INTO source_owners SELECT 'listenbrainz', owner, 0 FROM source_owners WHERE source = 'activitywatch'"##,
        r##"INSERT INTO source_owners SELECT 'trakt', owner, 0 FROM source_owners WHERE source = 'activitywatch'"##,
        r##"INSERT INTO source_owners SELECT 'steam', owner, 0 FROM source_owners WHERE source = 'activitywatch'"##,
        r##"INSERT INTO source_owners SELECT 'hardcover', owner, 0 FROM source_owners WHERE source = 'activitywatch'"##,
        r##"CREATE TABLE source_handoffs (source TEXT PRIMARY KEY NOT NULL, generation INTEGER NOT NULL, payload_json TEXT NOT NULL)"##,
        r##"ALTER TABLE views ADD COLUMN show_device_names INTEGER NOT NULL DEFAULT 0 CHECK (show_device_names IN (0, 1))"##,
        r##"UPDATE views SET show_device_names = 1 WHERE id = 'owner'"##,
        r##"CREATE INDEX events_device_time ON events (device_id, started_at)"##,
        r##"CREATE INDEX usage_device_time ON usage_hours (device_id, hour)"##,
    ],
    // Migration 12 (Rust-native, purely additive: no existing table, index, trigger or
    // row is touched). Outbox foundation of the sync protocol; the other `sync_*` tables
    // of §10.3 arrive with the steps that use them. Sync is OFF until a `sync_group` row
    // exists, so on a vault that never enables sync every one of these tables stays empty.
    &[
        r##"CREATE TABLE sync_group (id INTEGER PRIMARY KEY NOT NULL CHECK (id = 1), group_id TEXT NOT NULL, root_fingerprint TEXT NOT NULL, control_revision INTEGER NOT NULL DEFAULT 0 CHECK (control_revision >= 0), control_hash TEXT NOT NULL DEFAULT '', key_epoch INTEGER NOT NULL DEFAULT 1 CHECK (key_epoch >= 1), next_seq INTEGER NOT NULL DEFAULT 1 CHECK (next_seq BETWEEN 1 AND 9007199254740992), last_sealed_hash TEXT NOT NULL DEFAULT '0000000000000000000000000000000000000000000000000000000000000000', migration_phase TEXT NOT NULL DEFAULT 'none', normal_records INTEGER NOT NULL DEFAULT 0 CHECK (normal_records >= 0), normal_bytes INTEGER NOT NULL DEFAULT 0 CHECK (normal_bytes >= 0), reserve_records INTEGER NOT NULL DEFAULT 0 CHECK (reserve_records >= 0), reserve_bytes INTEGER NOT NULL DEFAULT 0 CHECK (reserve_bytes >= 0), archive_bytes INTEGER NOT NULL DEFAULT 0 CHECK (archive_bytes >= 0), redact_epoch INTEGER NOT NULL DEFAULT 0 CHECK (redact_epoch >= 0), privacy_sync_blocked INTEGER NOT NULL DEFAULT 0 CHECK (privacy_sync_blocked IN (0, 1)), privacy_blocked_intent TEXT NOT NULL DEFAULT '[]', created_at TEXT NOT NULL)"##,
        r##"CREATE TABLE sync_source_versions (source_id TEXT PRIMARY KEY NOT NULL, source TEXT NOT NULL, owner_device_id TEXT, owner_generation INTEGER NOT NULL CHECK (owner_generation >= 1), data_epoch INTEGER NOT NULL DEFAULT 1 CHECK (data_epoch >= 1))"##,
        r##"CREATE INDEX sync_source_versions_source ON sync_source_versions (source)"##,
        r##"CREATE TABLE sync_outbox (seq INTEGER PRIMARY KEY NOT NULL CHECK (seq BETWEEN 1 AND 9007199254740991), op_id TEXT NOT NULL UNIQUE, type TEXT NOT NULL, version INTEGER NOT NULL CHECK (version >= 1), class TEXT NOT NULL CHECK (class IN ('normal', 'reserve')), source_id TEXT REFERENCES sync_source_versions(source_id), owner_generation INTEGER, data_epoch INTEGER, payload BLOB NOT NULL, bytes INTEGER NOT NULL CHECK (bytes > 0), sealed_packet_id INTEGER, created_at TEXT NOT NULL, CHECK ((source_id IS NULL) = (owner_generation IS NULL) AND (source_id IS NULL) = (data_epoch IS NULL)))"##,
        r##"CREATE INDEX sync_outbox_unsealed ON sync_outbox (seq) WHERE sealed_packet_id IS NULL"##,
        r##"CREATE TABLE sync_packets (author TEXT NOT NULL, first_seq INTEGER NOT NULL CHECK (first_seq >= 1), last_seq INTEGER NOT NULL, hash TEXT NOT NULL UNIQUE, prev_hash TEXT NOT NULL, header BLOB NOT NULL, packet BLOB NOT NULL, publication_state TEXT NOT NULL DEFAULT 'sealed' CHECK (publication_state IN ('sealed', 'published')), required_receivers TEXT NOT NULL DEFAULT '[]', created_at TEXT NOT NULL, PRIMARY KEY (author, first_seq), CHECK (last_seq >= first_seq))"##,
        r##"CREATE TRIGGER sync_packets_no_overlap BEFORE INSERT ON sync_packets WHEN EXISTS (SELECT 1 FROM sync_packets WHERE author = NEW.author AND first_seq <= NEW.last_seq AND last_seq >= NEW.first_seq) BEGIN SELECT RAISE(ABORT, 'sync packet ranges overlap'); END"##,
        r##"CREATE TABLE sync_baseline (source_id TEXT PRIMARY KEY NOT NULL REFERENCES sync_source_versions(source_id), phase TEXT NOT NULL, cursor TEXT NOT NULL DEFAULT '', final_head INTEGER CHECK (final_head IS NULL OR final_head >= 0), updated_at TEXT NOT NULL)"##,
    ],
    // Migration 13 (Rust-native, purely additive: only new `sync_*` tables, indexes and
    // triggers on those tables; no existing object or row is touched). Importer state of
    // SENKRON-PROTOKOL §6 and §10.3. On a vault that never imports a packet every table
    // stays empty. No foreign keys: staging/cleanup order is explicit in the importer.
    &[
        r##"CREATE TABLE sync_peer_state (author TEXT PRIMARY KEY NOT NULL, applied_seq INTEGER NOT NULL DEFAULT 0 CHECK (applied_seq BETWEEN 0 AND 9007199254740991), last_packet_hash TEXT NOT NULL, halted TEXT, updated_at TEXT NOT NULL)"##,
        r##"CREATE TRIGGER sync_peer_state_monotonic BEFORE UPDATE ON sync_peer_state WHEN NEW.applied_seq < OLD.applied_seq BEGIN SELECT RAISE(ABORT, 'sync applied_seq never decreases'); END"##,
        r##"CREATE TABLE sync_packet_ledger (author TEXT NOT NULL, first_seq INTEGER NOT NULL CHECK (first_seq >= 1), last_seq INTEGER NOT NULL, hash TEXT NOT NULL UNIQUE, result TEXT NOT NULL CHECK (result IN ('applied')), applied_at TEXT NOT NULL, PRIMARY KEY (author, first_seq), CHECK (last_seq >= first_seq))"##,
        r##"CREATE TRIGGER sync_packet_ledger_no_overlap BEFORE INSERT ON sync_packet_ledger WHEN EXISTS (SELECT 1 FROM sync_packet_ledger WHERE author = NEW.author AND first_seq <= NEW.last_seq AND last_seq >= NEW.first_seq) BEGIN SELECT RAISE(ABORT, 'sync ledger ranges overlap'); END"##,
        r##"CREATE TRIGGER sync_packet_ledger_keep_update BEFORE UPDATE ON sync_packet_ledger BEGIN SELECT RAISE(ABORT, 'sync ledger is permanent'); END"##,
        r##"CREATE TRIGGER sync_packet_ledger_keep_delete BEFORE DELETE ON sync_packet_ledger BEGIN SELECT RAISE(ABORT, 'sync ledger is permanent'); END"##,
        r##"CREATE TABLE sync_operations (author TEXT NOT NULL, seq INTEGER NOT NULL CHECK (seq >= 1), op_id TEXT NOT NULL UNIQUE, payload_hash TEXT NOT NULL, result TEXT NOT NULL CHECK (result IN ('applied', 'filtered', 'staged', 'redacted')), PRIMARY KEY (author, seq))"##,
        r##"CREATE TABLE sync_entity_versions (source_id TEXT NOT NULL, entity TEXT NOT NULL, key TEXT NOT NULL, owner_generation INTEGER NOT NULL, writer TEXT NOT NULL, seq INTEGER NOT NULL, tag TEXT, PRIMARY KEY (source_id, entity, key))"##,
        r##"CREATE TABLE sync_event_aliases (alias_id TEXT PRIMARY KEY NOT NULL, source_id TEXT NOT NULL, dedup_key TEXT NOT NULL, canonical_id TEXT NOT NULL)"##,
        r##"CREATE INDEX sync_event_aliases_key ON sync_event_aliases (source_id, dedup_key)"##,
        r##"CREATE TABLE sync_tombstones (source_id TEXT NOT NULL, entity TEXT NOT NULL, key TEXT NOT NULL, author TEXT NOT NULL, seq INTEGER NOT NULL, owner_generation INTEGER NOT NULL, authorization TEXT, created_at TEXT NOT NULL, PRIMARY KEY (source_id, entity, key))"##,
        r##"CREATE TABLE sync_purge_fences (purge_id TEXT PRIMARY KEY NOT NULL, source_id TEXT NOT NULL, device_id TEXT, from_at TEXT, to_at TEXT, from_us INTEGER, to_us INTEGER, new_data_epoch INTEGER NOT NULL CHECK (new_data_epoch >= 1), cutoff TEXT NOT NULL, authorization TEXT NOT NULL, content_hash TEXT NOT NULL, author TEXT, seq INTEGER, created_at TEXT NOT NULL)"##,
        r##"CREATE INDEX sync_purge_fences_source ON sync_purge_fences (source_id)"##,
        r##"CREATE TABLE sync_snapshot_stage (source_id TEXT NOT NULL, generation INTEGER NOT NULL, snapshot_id TEXT NOT NULL UNIQUE, owner_generation INTEGER NOT NULL, data_epoch INTEGER NOT NULL, author TEXT NOT NULL, status TEXT NOT NULL CHECK (status IN ('staging', 'committed', 'aborted', 'superseded', 'policy_discarded')), begin_json TEXT NOT NULL, created_at TEXT NOT NULL, PRIMARY KEY (source_id, generation, snapshot_id))"##,
        r##"CREATE TABLE sync_snapshot_parts (snapshot_id TEXT NOT NULL, part_index INTEGER NOT NULL CHECK (part_index >= 0), part_sha256 TEXT NOT NULL, chunk_json TEXT NOT NULL, bytes INTEGER NOT NULL CHECK (bytes >= 0), PRIMARY KEY (snapshot_id, part_index))"##,
        r##"CREATE TABLE sync_snapshot_heads (source_id TEXT PRIMARY KEY NOT NULL, owner_generation INTEGER NOT NULL, generation INTEGER NOT NULL, snapshot_id TEXT NOT NULL, committed_at TEXT NOT NULL)"##,
        r##"CREATE TABLE sync_pending (hash TEXT PRIMARY KEY NOT NULL, author TEXT NOT NULL, first_seq INTEGER NOT NULL, last_seq INTEGER NOT NULL, dependency TEXT NOT NULL CHECK (dependency IN ('gap', 'control', 'key', 'upgrade', 'handoff')), packet BLOB NOT NULL, bytes INTEGER NOT NULL CHECK (bytes > 0), created_at TEXT NOT NULL)"##,
        r##"CREATE INDEX sync_pending_author ON sync_pending (author, first_seq)"##,
        r##"CREATE TABLE sync_receipts (receiver TEXT NOT NULL, author TEXT NOT NULL, applied_seq INTEGER NOT NULL CHECK (applied_seq >= 0), hash TEXT NOT NULL, signed BLOB, updated_at TEXT NOT NULL, PRIMARY KEY (receiver, author))"##,
        r##"CREATE TRIGGER sync_receipts_monotonic BEFORE UPDATE ON sync_receipts WHEN NEW.applied_seq < OLD.applied_seq BEGIN SELECT RAISE(ABORT, 'sync receipt never decreases'); END"##,
        r##"CREATE TABLE sync_handoffs (handoff_id TEXT PRIMARY KEY NOT NULL, source_id TEXT NOT NULL, from_device_id TEXT NOT NULL, to_device_id TEXT NOT NULL, from_generation INTEGER NOT NULL, to_generation INTEGER NOT NULL, final_seq INTEGER NOT NULL, status TEXT NOT NULL CHECK (status IN ('ready', 'consumed')), content_hash TEXT NOT NULL, cursor BLOB NOT NULL, created_at TEXT NOT NULL)"##,
        r##"CREATE TABLE sync_handoff_parts (handoff_id TEXT NOT NULL, part_index INTEGER NOT NULL CHECK (part_index >= 0), part_count INTEGER NOT NULL, part_sha256 TEXT NOT NULL, data BLOB NOT NULL, PRIMARY KEY (handoff_id, part_index))"##,
    ],
    // Migration 14 (Rust-native, purely additive: only new `sync_*` tables and triggers on
    // those tables; no existing object or row is touched). Persistent trust of
    // SENKRON-PROTOKOL §2.1–§2.4/§10.3: pinned owner anchor, the exact signed control chain,
    // the device projection, sealed key material and the owner-root wrap. Sync stays OFF
    // until a `sync_group` row exists; on a vault that never enables it every table is empty.
    &[
        r##"CREATE TABLE sync_trust_anchor (id INTEGER PRIMARY KEY NOT NULL CHECK (id = 1), group_id TEXT NOT NULL, owner_pk BLOB NOT NULL CHECK (length(owner_pk) = 32), pinned_at TEXT NOT NULL)"##,
        r##"CREATE TRIGGER sync_trust_anchor_keep_update BEFORE UPDATE ON sync_trust_anchor BEGIN SELECT RAISE(ABORT, 'sync trust anchor is permanent'); END"##,
        r##"CREATE TRIGGER sync_trust_anchor_keep_delete BEFORE DELETE ON sync_trust_anchor BEGIN SELECT RAISE(ABORT, 'sync trust anchor is permanent'); END"##,
        r##"CREATE TABLE sync_controls (revision INTEGER PRIMARY KEY NOT NULL CHECK (revision >= 1), hash TEXT NOT NULL UNIQUE, prev_hash TEXT NOT NULL, doc BLOB NOT NULL CHECK (length(doc) BETWEEN 1 AND 262144), created_at TEXT NOT NULL)"##,
        r##"CREATE TRIGGER sync_controls_chain BEFORE INSERT ON sync_controls WHEN NEW.revision != COALESCE((SELECT MAX(revision) FROM sync_controls), 0) + 1 OR NEW.prev_hash != COALESCE((SELECT hash FROM sync_controls WHERE revision = NEW.revision - 1), '0000000000000000000000000000000000000000000000000000000000000000') BEGIN SELECT RAISE(ABORT, 'sync control chain is not contiguous'); END"##,
        r##"CREATE TRIGGER sync_controls_keep_update BEFORE UPDATE ON sync_controls BEGIN SELECT RAISE(ABORT, 'sync controls are permanent'); END"##,
        r##"CREATE TRIGGER sync_controls_keep_delete BEFORE DELETE ON sync_controls BEGIN SELECT RAISE(ABORT, 'sync controls are permanent'); END"##,
        r##"CREATE TABLE sync_control_forks (revision INTEGER NOT NULL CHECK (revision >= 1), hash TEXT NOT NULL, seen_at TEXT NOT NULL, PRIMARY KEY (revision, hash))"##,
        r##"CREATE TABLE sync_devices (device_id TEXT PRIMARY KEY NOT NULL, sign_pk BLOB NOT NULL UNIQUE CHECK (length(sign_pk) = 32), kx_pk BLOB NOT NULL UNIQUE CHECK (length(kx_pk) = 32), role TEXT NOT NULL CHECK (role IN ('desktop', 'server')), status TEXT NOT NULL CHECK (status IN ('active', 'revoked')), admitted_revision INTEGER NOT NULL CHECK (admitted_revision >= 1))"##,
        r##"CREATE TABLE sync_keys (name TEXT PRIMARY KEY NOT NULL, nonce BLOB NOT NULL, ciphertext BLOB NOT NULL, updated_at TEXT NOT NULL)"##,
        r##"CREATE TABLE sync_owner (id INTEGER PRIMARY KEY NOT NULL CHECK (id = 1), group_id TEXT NOT NULL, owner_pk BLOB NOT NULL CHECK (length(owner_pk) = 32), nonce BLOB NOT NULL, ciphertext BLOB NOT NULL, created_at TEXT NOT NULL)"##,
    ],
    // Migration 15 (Rust-native, purely additive: two new `sync_pair_*` tables, an index and a
    // trigger on them; no existing object or row is touched). Device pairing state of
    // SENKRON-PROTOKOL §2.3: the owner's invites (single use, TTL, failed attempts, the exact
    // request/offer/complete bytes) and the joining device's one pending join. Ephemeral
    // private keys and the pair challenge live sealed in `sync_keys`, never here.
    &[
        r##"CREATE TABLE sync_pair_owner (pair_id TEXT PRIMARY KEY NOT NULL, group_id TEXT NOT NULL, fields BLOB NOT NULL, code_hash BLOB NOT NULL CHECK (length(code_hash) = 32), state TEXT NOT NULL CHECK (state IN ('open', 'requested', 'approved', 'completed', 'rejected', 'expired', 'cancelled')), attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0), created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, client_eph_pk BLOB, request BLOB, request_sha256 TEXT, client_nonce BLOB, device_id TEXT, sign_pk BLOB, kx_pk BLOB, device_name TEXT, owner_nonce BLOB, offer BLOB, offer_sha256 TEXT, history_epochs TEXT, admitted_revision INTEGER, confirm_sha256 TEXT, complete BLOB, completed_at INTEGER)"##,
        r##"CREATE UNIQUE INDEX sync_pair_owner_live ON sync_pair_owner (state) WHERE state IN ('open', 'requested', 'approved')"##,
        r##"CREATE TRIGGER sync_pair_owner_terminal BEFORE UPDATE OF state ON sync_pair_owner WHEN OLD.state IN ('completed', 'rejected', 'expired', 'cancelled') AND NEW.state != OLD.state BEGIN SELECT RAISE(ABORT, 'sync pair state is final'); END"##,
        r##"CREATE TABLE sync_pair_join (id INTEGER PRIMARY KEY NOT NULL CHECK (id = 1), pair_id TEXT NOT NULL, group_id TEXT NOT NULL, owner_pk BLOB NOT NULL CHECK (length(owner_pk) = 32), fields BLOB NOT NULL, code_hash BLOB NOT NULL CHECK (length(code_hash) = 32), state TEXT NOT NULL CHECK (state IN ('requested', 'confirmed', 'installed', 'failed')), attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0), created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, client_eph_pk BLOB NOT NULL, request BLOB NOT NULL, request_sha256 TEXT NOT NULL, client_nonce BLOB NOT NULL, offer_sha256 TEXT, admitted_revision INTEGER, confirm BLOB, confirm_sha256 TEXT, complete_sha256 TEXT)"##,
    ],
    // Migration 16 (Rust-native, additive: three rows). Local ownership of the self-hosted scrobble
    // readers Maloja and Koito (S.1/S.2), seeded like the other cloud sources: this device owns
    // them at generation 0. A sync group created earlier gets their `initial` grant from its
    // owner device (`sync_control::owner_grant_missing_sources`).
    &[
        r##"INSERT OR IGNORE INTO source_owners SELECT 'maloja', owner, 0 FROM source_owners WHERE source = 'activitywatch'"##,
        r##"INSERT OR IGNORE INTO source_owners SELECT 'koito', owner, 0 FROM source_owners WHERE source = 'activitywatch'"##,
        // S.3: the push intake `scrobble` (ListenBrainz-compatible scrobble API), same seeding.
        r##"INSERT OR IGNORE INTO source_owners SELECT 'scrobble', owner, 0 FROM source_owners WHERE source = 'activitywatch'"##,
    ],
    // Migration 17 (Rust-native, purely additive: one new table). K6b "leave the group": the
    // `device.leave` record a member signed as the LAST record of its chain (SENKRON-PROTOKOL
    // §4.8). One row per leaving device; later packets of that author are refused
    // (`DEVICE_LEFT`) and the owner's `leave-approve` revokes the device from it. Empty on every
    // vault that never saw a leave.
    &[
        r##"CREATE TABLE IF NOT EXISTS sync_left (device_id TEXT PRIMARY KEY NOT NULL, seq INTEGER NOT NULL CHECK (seq >= 1), noted_at TEXT NOT NULL)"##,
    ],
    // Migration 18 (Rust-native): `/v1/stats/*` ranking rows carry `image_event`, the newest
    // contributing event of the group (instant, then id). `summary_groups` is a transient job
    // table, so it is dropped and recreated with the two extra columns (ALTER TABLE ADD COLUMN
    // is not idempotent, and migrations here are re-runnable); in-flight jobs are simply lost.
    &[
        r##"DROP TABLE IF EXISTS summary_groups"##,
        r##"CREATE TABLE summary_groups (job_id TEXT NOT NULL REFERENCES summary_work(id) ON DELETE CASCADE, kind TEXT NOT NULL, key TEXT NOT NULL, name TEXT NOT NULL, name_key TEXT NOT NULL, count INTEGER NOT NULL, seconds INTEGER, estimated INTEGER NOT NULL, item_id TEXT, image_at TEXT, image_event TEXT, PRIMARY KEY (job_id, kind, key))"##,
        r##"CREATE TRIGGER summary_group_insert AFTER INSERT ON summary_groups BEGIN UPDATE summary_work SET groups_count = groups_count + 1, bytes_count = bytes_count + length(CAST(NEW.key AS BLOB)) + length(CAST(NEW.name AS BLOB)) + length(CAST(NEW.name_key AS BLOB)) + 128 WHERE id = NEW.job_id; END"##,
        r##"CREATE TRIGGER summary_group_update AFTER UPDATE ON summary_groups BEGIN UPDATE summary_work SET bytes_count = bytes_count + length(CAST(NEW.name AS BLOB)) + length(CAST(NEW.name_key AS BLOB)) - length(CAST(OLD.name AS BLOB)) - length(CAST(OLD.name_key AS BLOB)) WHERE id = NEW.job_id; END"##,
    ],
    // Migration 19 (Rust-native, purely additive: one index). Music-source handover: the newest listen of
    // one source is an index seek, not a scan of the source's events (the music-source status
    // asks for it on every read and the "previous source" backfill resolves its start from it).
    // Also in 19: the one-shot `backfill_days_on_first_enable` of the stored source settings becomes
    // `backfill_on_first_enable = "days"` + `backfill_days` (clamped to the source's new bound; a
    // zero/null value is just dropped, the defaults are `none`/0). Only records holding the old key
    // change; idempotent.
    &[
        r##"CREATE INDEX IF NOT EXISTS events_source_type_time ON events (source, type, started_at DESC)"##,
        r##"UPDATE settings SET value_json = CASE WHEN CAST(json_extract(value_json, '$.backfill_days_on_first_enable') AS INTEGER) > 0 THEN json_set(json_remove(value_json, '$.backfill_days_on_first_enable'), '$.backfill_on_first_enable', 'days', '$.backfill_days', MIN(CAST(json_extract(value_json, '$.backfill_days_on_first_enable') AS INTEGER), 90)) ELSE json_remove(value_json, '$.backfill_days_on_first_enable') END WHERE key IN ('source:activitywatch') AND json_valid(value_json) AND json_type(value_json) = 'object' AND json_type(value_json, '$.backfill_days_on_first_enable') IS NOT NULL"##,
        r##"UPDATE settings SET value_json = CASE WHEN CAST(json_extract(value_json, '$.backfill_days_on_first_enable') AS INTEGER) > 0 THEN json_set(json_remove(value_json, '$.backfill_days_on_first_enable'), '$.backfill_on_first_enable', 'days', '$.backfill_days', MIN(CAST(json_extract(value_json, '$.backfill_days_on_first_enable') AS INTEGER), 36500)) ELSE json_remove(value_json, '$.backfill_days_on_first_enable') END WHERE key IN ('source:lastfm', 'source:listenbrainz', 'source:maloja', 'source:koito', 'source:trakt') AND json_valid(value_json) AND json_type(value_json) = 'object' AND json_type(value_json, '$.backfill_days_on_first_enable') IS NOT NULL"##,
    ],
    // Migration 20 (Rust-native, purely additive: one table). K33 track length cache: how long a
    // track is (MusicBrainz recording length, then Last.fm `track.getInfo`), used only to give
    // listens whose source reports no duration an *estimated* one. A miss is a NULL length with
    // a retry time. Bounded by the code (`track_length::MAX_ENTRIES`), derived, never exported.
    &[
        r##"CREATE TABLE IF NOT EXISTS track_lengths (track_key TEXT PRIMARY KEY NOT NULL, length_s INTEGER CHECK (length_s IS NULL OR length_s BETWEEN 1 AND 86400), source TEXT NOT NULL CHECK (source IN ('musicbrainz', 'lastfm', 'none')), retry_at REAL NOT NULL DEFAULT 0, checked_at REAL NOT NULL)"##,
    ],
    // Migration 21 (Rust-native). The K33 track length cache also takes lengths a scrobbling
    // client sent (`source = 'client'`): the CHECK is widened by rebuilding the (derived) table
    // and keeping its rows. Re-runnable: a leftover copy target is dropped first.
    &[
        r##"DROP TABLE IF EXISTS track_lengths_new"##,
        r##"CREATE TABLE track_lengths_new (track_key TEXT PRIMARY KEY NOT NULL, length_s INTEGER CHECK (length_s IS NULL OR length_s BETWEEN 1 AND 86400), source TEXT NOT NULL CHECK (source IN ('musicbrainz', 'lastfm', 'client', 'none')), retry_at REAL NOT NULL DEFAULT 0, checked_at REAL NOT NULL)"##,
        r##"INSERT INTO track_lengths_new SELECT track_key, length_s, source, retry_at, checked_at FROM track_lengths"##,
        r##"DROP TABLE track_lengths"##,
        r##"ALTER TABLE track_lengths_new RENAME TO track_lengths"##,
    ],
    // Migration 22 (Rust-native, purely additive: one new table and one trigger). K37 packet
    // relay: a VDS (the HTTPS push receiver) keeps the exact sealed bytes of every member
    // packet it applied, so a computer in full-copy mode can fetch the other computers'
    // packets from it. Unbounded by decision (the full history must reach every computer),
    // derived from the packets (never exported) and forgotten when the group is left. Empty
    // on every vault that does not receive pushes.
    &[
        r##"CREATE TABLE IF NOT EXISTS sync_relay (author TEXT NOT NULL, first_seq INTEGER NOT NULL CHECK (first_seq >= 1), last_seq INTEGER NOT NULL, hash TEXT NOT NULL UNIQUE, packet BLOB NOT NULL CHECK (length(packet) > 0), created_at TEXT NOT NULL, PRIMARY KEY (author, first_seq), CHECK (last_seq >= first_seq))"##,
        r##"CREATE TRIGGER IF NOT EXISTS sync_relay_no_overlap BEFORE INSERT ON sync_relay WHEN EXISTS (SELECT 1 FROM sync_relay WHERE author = NEW.author AND first_seq <= NEW.last_seq AND last_seq >= NEW.first_seq) BEGIN SELECT RAISE(ABORT, 'sync relay ranges overlap'); END"##,
    ],
    // Migration 23 (Rust-native, purely additive: one new table). K36 one-click panel login: the
    // VDS keeps one grant per paired device (id, device, a digest of the secret, creation and
    // last use). Idle for 90 days kills it. Never exported, forgotten when the group is left.
    &[
        r##"CREATE TABLE IF NOT EXISTS panel_grants (id TEXT PRIMARY KEY NOT NULL, device_id TEXT NOT NULL UNIQUE, secret_hash TEXT NOT NULL CHECK (length(secret_hash) = 64), created_at TEXT NOT NULL, last_used_at TEXT NOT NULL)"##,
    ],
    // Migration 24 (Rust-native, purely additive: two nullable columns and one index). K48
    // hybrid capsule: the ML-KEM-768 public key of a group device (`sync_devices`, projected
    // from the control document) and of a pending joiner (`sync_pair_owner`). NULL only on rows
    // written before this migration; a group from that era cannot replay its v1 control chain
    // and fails sync operations with a clear code, the rest of the vault is untouched. The
    // private key lives sealed in `sync_keys` (`device_kx_pq_dk`), never here.
    &[
        r##"ALTER TABLE sync_devices ADD COLUMN kx_pq_pk BLOB CHECK (kx_pq_pk IS NULL OR length(kx_pq_pk) = 1184)"##,
        r##"CREATE UNIQUE INDEX IF NOT EXISTS sync_devices_kx_pq_pk ON sync_devices (kx_pq_pk) WHERE kx_pq_pk IS NOT NULL"##,
        r##"ALTER TABLE sync_pair_owner ADD COLUMN kx_pq_pk BLOB CHECK (kx_pq_pk IS NULL OR length(kx_pq_pk) = 1184)"##,
    ],
    // Migration 25 (Rust-native, purely additive: three triggers). K52 genres: the Wrapped
    // `genres` document reads the `genres` the background media job cached in `media_cache`, so
    // a cache write that adds, changes or drops a genre list invalidates the cached summary
    // results (the revision moves). Writes without a genre list (covers, misses, other
    // metadata) leave the revision alone, so the media job's steady stream of writes does not
    // flush every cached statistic.
    &[
        r##"CREATE TRIGGER IF NOT EXISTS summary_media_genres_insert AFTER INSERT ON media_cache WHEN json_extract(NEW.metadata_json, '$.genres[0]') IS NOT NULL BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER IF NOT EXISTS summary_media_genres_update AFTER UPDATE ON media_cache WHEN json_extract(NEW.metadata_json, '$.genres') IS NOT json_extract(OLD.metadata_json, '$.genres') OR json_extract(NEW.metadata_json, '$.status') IS NOT json_extract(OLD.metadata_json, '$.status') AND json_extract(NEW.metadata_json, '$.genres[0]') IS NOT NULL BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
        r##"CREATE TRIGGER IF NOT EXISTS summary_media_genres_delete AFTER DELETE ON media_cache WHEN json_extract(OLD.metadata_json, '$.genres[0]') IS NOT NULL BEGIN UPDATE summary_revision SET revision = revision + 1 WHERE id = 1; END"##,
    ],
    // Migration 26 (Rust-native, purely additive): `media_cache.event_at`, the time of the newest
    // event an entry was stored for. A full cache drops the entry with the oldest one instead
    // of refusing every new title (`media::put`). Existing rows start at 0, so they go first.
    &[r##"ALTER TABLE media_cache ADD COLUMN event_at REAL NOT NULL DEFAULT 0"##],
    // Migration 27 (Rust-native, purely additive: two rows). Local ownership of the read-only
    // desktop game collectors Heroic and Lutris, seeded like the other local sources: this
    // device owns them at generation 0.
    &[
        r##"INSERT OR IGNORE INTO source_owners SELECT 'heroic', owner, 0 FROM source_owners WHERE source = 'activitywatch'"##,
        r##"INSERT OR IGNORE INTO source_owners SELECT 'lutris', owner, 0 FROM source_owners WHERE source = 'activitywatch'"##,
    ],
    // Migration 28 (Rust-native, purely additive: one table and one index). Show, movie and game
    // reviews & ratings with opt-in `public` visibility (default `private`) and LWW tombstones
    // synchronized via sourceless `review.set` records.
    &[
        r##"CREATE TABLE IF NOT EXISTS reviews (kind TEXT NOT NULL CHECK (kind IN ('show', 'movie', 'game')), item_key TEXT NOT NULL, title TEXT NOT NULL, rating INTEGER CHECK (rating IS NULL OR rating BETWEEN 1 AND 10), body TEXT NOT NULL DEFAULT '', spoiler INTEGER NOT NULL DEFAULT 0 CHECK (spoiler IN (0, 1)), visibility TEXT NOT NULL DEFAULT 'private' CHECK (visibility IN ('private', 'public')), tombstone INTEGER NOT NULL DEFAULT 0 CHECK (tombstone IN (0, 1)), created_at TEXT NOT NULL, updated_at TEXT NOT NULL, changed_at TEXT NOT NULL, by TEXT NOT NULL DEFAULT '', PRIMARY KEY (kind, item_key))"##,
        r##"CREATE INDEX IF NOT EXISTS reviews_public_updated ON reviews (visibility, tombstone, updated_at DESC)"##,
    ],
    // Migration 29 (Rust-native, additive: one row). Local ownership of the RetroAchievements
    // cloud collector, seeded like the other cloud sources: this device owns it at generation 0.
    &[
        r##"INSERT OR IGNORE INTO source_owners SELECT 'retroachievements', owner, 0 FROM source_owners WHERE source = 'activitywatch'"##,
    ],
    // Migration 30 (Rust-native, additive: one row). Local ownership of the push-only game
    // scrobble intake `game_scrobble`, seeded like the other transferable sources.
    &[
        r##"INSERT OR IGNORE INTO source_owners SELECT 'game_scrobble', owner, 0 FROM source_owners WHERE source = 'activitywatch'"##,
    ],
    // Migration 31 (Rust-native): Reviews now also support `kind = 'book'`. The CHECK constraint
    // is widened by rebuilding the `reviews` table while preserving existing rows and recreating
    // its index. Re-runnable: a leftover copy target is dropped first.
    &[
        r##"DROP TABLE IF EXISTS reviews_new"##,
        r##"CREATE TABLE reviews_new (kind TEXT NOT NULL CHECK (kind IN ('show', 'movie', 'game', 'book')), item_key TEXT NOT NULL, title TEXT NOT NULL, rating INTEGER CHECK (rating IS NULL OR rating BETWEEN 1 AND 10), body TEXT NOT NULL DEFAULT '', spoiler INTEGER NOT NULL DEFAULT 0 CHECK (spoiler IN (0, 1)), visibility TEXT NOT NULL DEFAULT 'private' CHECK (visibility IN ('private', 'public')), tombstone INTEGER NOT NULL DEFAULT 0 CHECK (tombstone IN (0, 1)), created_at TEXT NOT NULL, updated_at TEXT NOT NULL, changed_at TEXT NOT NULL, by TEXT NOT NULL DEFAULT '', PRIMARY KEY (kind, item_key))"##,
        r##"INSERT INTO reviews_new (kind, item_key, title, rating, body, spoiler, visibility, tombstone, created_at, updated_at, changed_at, by) SELECT kind, item_key, title, rating, body, spoiler, visibility, tombstone, created_at, updated_at, changed_at, by FROM reviews"##,
        r##"DROP TABLE reviews"##,
        r##"ALTER TABLE reviews_new RENAME TO reviews"##,
        r##"CREATE INDEX IF NOT EXISTS reviews_public_updated ON reviews (visibility, tombstone, updated_at DESC)"##,
    ],
    // Migration 32 (Rust-native, additive): persistent media catalog (`media_items`,
    // `media_identifiers`, `media_relations`), nullable `events.media_item_id`, and covering
    // indexes for indexed history pagination and title lookups.
    &[
        r##"CREATE TABLE IF NOT EXISTS media_items (id TEXT PRIMARY KEY, kind TEXT NOT NULL CHECK (kind IN ('show','season','episode','movie','game','book','artist','album','track')), title TEXT NOT NULL, norm_title TEXT NOT NULL, subtitle TEXT, release_year INTEGER, meta_json TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)"##,
        r##"CREATE TABLE IF NOT EXISTS media_identifiers (scheme TEXT NOT NULL, value TEXT NOT NULL, media_item_id TEXT NOT NULL REFERENCES media_items(id) ON DELETE CASCADE, PRIMARY KEY (scheme, value))"##,
        r##"CREATE INDEX IF NOT EXISTS media_identifiers_item ON media_identifiers (media_item_id)"##,
        r##"CREATE TABLE IF NOT EXISTS media_relations (parent_id TEXT NOT NULL REFERENCES media_items(id) ON DELETE CASCADE, child_id TEXT NOT NULL REFERENCES media_items(id) ON DELETE CASCADE, rel TEXT NOT NULL CHECK (rel IN ('season_of','episode_of','album_of','track_of')), position INTEGER, PRIMARY KEY (parent_id, child_id, rel))"##,
        r##"CREATE INDEX IF NOT EXISTS media_relations_parent ON media_relations (parent_id, rel, position)"##,
        r##"ALTER TABLE events ADD COLUMN media_item_id TEXT"##,
        r##"CREATE INDEX IF NOT EXISTS events_media_item_time ON events (media_item_id, started_at DESC, id DESC) WHERE media_item_id IS NOT NULL"##,
        r##"CREATE INDEX IF NOT EXISTS media_items_kind_norm ON media_items (kind, norm_title)"##,
    ],
    // Migration 33 (Rust-native, additive): incremental change feed (`change_log`) and opt-in
    // signed webhooks (`webhooks`).
    &[
        r##"CREATE TABLE IF NOT EXISTS change_log (seq INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, entity_id TEXT NOT NULL, event_type TEXT, created_at INTEGER NOT NULL)"##,
        r##"CREATE INDEX IF NOT EXISTS change_log_created ON change_log (created_at)"##,
        r##"CREATE TABLE IF NOT EXISTS webhooks (id TEXT PRIMARY KEY, name TEXT NOT NULL, url TEXT NOT NULL, events_json TEXT NOT NULL, secret_hex TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)"##,
    ],
    // Migration 34: existing hooks must opt in again before local delivery.
    &[
        r##"ALTER TABLE webhooks ADD COLUMN allow_local INTEGER NOT NULL DEFAULT 0 CHECK (allow_local IN (0, 1))"##,
    ],
    // Migration 35 (Rust-native, purely additive): record review visibility on `change_log`
    // rows (`KAPI-301`), optional per-webhook `view_id` scoping, and store per-webhook delivery
    // cursors in an indexed table (`KAPI-310`), migrating any existing
    // `settings["webhooks.delivery_state"]` JSON entries into it.
    &[
        r##"ALTER TABLE change_log ADD COLUMN visibility TEXT"##,
        r##"ALTER TABLE webhooks ADD COLUMN view_id TEXT"##,
        r##"CREATE TABLE IF NOT EXISTS webhook_delivery_state (webhook_id TEXT PRIMARY KEY REFERENCES webhooks(id) ON DELETE CASCADE, last_seq INTEGER NOT NULL DEFAULT 0, failures INTEGER NOT NULL DEFAULT 0, next_retry_at INTEGER NOT NULL DEFAULT 0)"##,
        r##"INSERT OR IGNORE INTO webhook_delivery_state (webhook_id, last_seq, failures, next_retry_at) SELECT j.key, COALESCE(CAST(json_extract(j.value, '$.last_seq') AS INTEGER), 0), COALESCE(CAST(json_extract(j.value, '$.failures') AS INTEGER), 0), COALESCE(CAST(json_extract(j.value, '$.next_retry_at') AS INTEGER), 0) FROM settings s, json_each(s.value_json) j WHERE s.key = 'webhooks.delivery_state' AND json_valid(s.value_json) AND json_type(s.value_json) = 'object' AND json_type(j.value) = 'object' AND EXISTS (SELECT 1 FROM webhooks w WHERE w.id = j.key)"##,
        r##"DELETE FROM settings WHERE key = 'webhooks.delivery_state'"##,
    ],
];
