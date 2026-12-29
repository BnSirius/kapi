use super::{apply_control_purges, code_of, elapsed_reached, store_code, SyncWorker, TickReport};
use crate::error::{Error, Result};
use crate::folder::{ControlFile, DeviceKeys, ScanReport};
use crate::https::{self, Halt, PushTransport};
use crate::importer::Importer;
use crate::stored_trust::StoredTrust;
use kapi_store::sync_control::{self as control, ControlOutcome};
use kapi_store::sync_history::{self, StepOutcome as HistoryStep};
use kapi_store::sync_hooks::{baseline_step, BaselineProgress, BASELINE_CHUNK_ROWS};
use kapi_store::sync_outbox::OutboxError;
use kapi_store::sync_state::{self, PushTarget};
use kapi_store::{Database, Error as StoreError};
use std::sync::Arc;

impl SyncWorker {
    /// K6b: move a leave along after this tick's seal/publish/push: queue drained -> the
    /// `device.leave` record; record published -> the group is forgotten on this device.
    pub(super) fn advance_leave(&mut self, report: &mut TickReport) {
        use kapi_store::sync_leave::{advance, Progress};
        let at = self.clock.now();
        match advance(&self.db, at) {
            Ok(Progress::Idle) => {}
            Ok(Progress::Draining { .. }) => report.leave = Some("waiting"),
            Ok(Progress::Announced { .. }) => report.leave = Some("announced"),
            Ok(Progress::Left) => {
                report.leave = Some("left");
                self.release_folder();
            }
            Err(error) => report.error = report.error.or(Some(store_code(&error))),
        }
    }

    /// Owner: finish the departures members announced (SENKRON-PROTOKOL §4.8). It runs after the
    /// tick's import, so a `device.leave` record applied this tick is revoked in the same tick;
    /// the control revision it writes goes out with the next tick's control publish. The store
    /// function is the manual command's own `approve_in`: a revoke happens only for a record
    /// that was applied, and an error rolls everything back and is tried again next tick.
    pub(super) fn auto_leave(&mut self, report: &mut TickReport) {
        if !self.config.auto_leave {
            return;
        }
        match kapi_store::sync_leave::auto_approve(&self.db, self.clock.now()) {
            Ok(done) => {
                for a in &done.actions {
                    let who = a.name.as_deref().unwrap_or(&a.device_id);
                    match a.revoked {
                        Some((revision, epoch)) => eprintln!(
                            "kapi sync: {who} gruptan ayrıldı (otomatik): cihaz çıkarıldı, kontrol revizyonu {revision}, anahtar dönemi {epoch}"
                        ),
                        None => eprintln!(
                            "kapi sync: {who} gruptan ayrılıyor (otomatik): {} devir onaylandı",
                            a.granted.len()
                        ),
                    }
                    report.auto_leave_done += 1;
                    report.auto_leave_revoked += usize::from(a.revoked.is_some());
                }
                for (device, code) in &done.failed {
                    eprintln!("kapi sync: otomatik ayrılma onayı başarısız ({device}): {code}; sonraki turda yeniden denenecek");
                }
                if !done.failed.is_empty() {
                    report.error = report.error.or(Some("LEAVE_AUTO_FAILED"));
                }
            }
            Err(error) => report.error = report.error.or(Some(store_code(&error))),
        }
    }

    pub(super) fn reconcile(&mut self, report: &mut TickReport) {
        match self.db.read(sync_state::reconcile_pending) {
            Ok(false) => {}
            Ok(true) => match self.db.transaction(sync_state::reconcile_source_owners) {
                Ok(changed) => report.reconciled = changed,
                Err(error) => report.error = Some(store_code(&error)),
            },
            Err(error) => report.error = Some(store_code(&error)),
        }
        // K14: a grant for this device's pre-join cloud history arrived: the job begins.
        if self.db.read(sync_history::start_pending).unwrap_or(false) {
            let at = self.clock.now();
            if let Err(error) = self
                .db
                .transaction(|c| sync_history::start(c, at).map(|_| ()))
            {
                report.error = Some(store_code(&error));
            }
        }
        // This device's own ActivityWatch source (granted at pairing) has no baseline yet.
        if self
            .db
            .read(sync_state::activitywatch_baseline_missing)
            .unwrap_or(false)
        {
            let at = self.clock.now();
            if let Err(error) = self
                .db
                .transaction(|c| sync_state::start_activitywatch_baseline(c, at).map(|_| ()))
            {
                report.error = Some(store_code(&error));
            }
        }
    }

    /// Owner: groups paired before ActivityWatch became per-device get the missing grants
    /// (one revision); the revision is published by `publish_controls` right after.
    pub(super) fn grant_missing_activitywatch(&mut self) {
        let Ok((owner, missing)) = self.db.read(|c| {
            let owner = control::is_owner(c)?;
            let missing = owner && !control::devices_without_activitywatch(c)?.is_empty();
            Ok((owner, missing))
        }) else {
            return;
        };
        if owner && missing {
            let at = self.clock.now();
            let _ = self
                .db
                .transaction(|c| control::owner_grant_missing_activitywatch(c, at));
        }
    }

    /// Owner: groups created before a source existed (Maloja, Koito) get its `initial` grant
    /// (one revision); the revision is published by `publish_controls` right after.
    pub(super) fn grant_missing_sources(&mut self) {
        let Ok((owner, missing)) = self.db.read(|c| {
            let owner = control::is_owner(c)?;
            let missing = owner && !control::sources_without_grant(c)?.is_empty();
            Ok((owner, missing))
        }) else {
            return;
        };
        if owner && missing {
            let at = self.clock.now();
            let _ = self
                .db
                .transaction(|c| control::owner_grant_missing_sources(c, at));
        }
    }

    /// §4.5: an authorized purge in the control chain is applied now, without waiting for
    /// the data stream's sequence gap to close. Already fenced purges are skipped.
    pub(super) fn apply_control_purges(&mut self, report: &mut TickReport) -> Result<()> {
        report.control_purges += apply_control_purges(&self.db, &self.clock)?;
        Ok(())
    }

    /// HTTPS delivery (6.4): owner control documents first (a packet may need the revision),
    /// then the sealed packets the server has not acknowledged. Failures back off
    /// (1/2/4/8/16/32/60 s, +-20 %); a refusal (`401/403/409/426`...) is retried only every
    /// quarter of an hour so a revoked device does not hammer the server.
    pub(super) fn push(&mut self, target: &PushTarget, report: &mut TickReport) -> Result<()> {
        let push_due = self.https.push.is_due(self.clock.now());
        let Some(transport) = self.config.push.as_ref().map(|h| Arc::clone(&h.0)) else {
            return if push_due {
                Err(Error::BadPacket("no transport"))
            } else {
                Ok(())
            };
        };
        let db = Arc::clone(&self.db);
        let importer = Importer::new(Arc::clone(&self.clock));
        if !push_due {
            // Copy tracks its own backoff; a failing push must not starve it.
            self.copy(&db, &importer, &*transport, target, report);
            return Ok(());
        }
        // Stay current without the folder: control chain, key capsule, owner's capsule uploads.
        let pulled = crate::pull::pull_round(&db, &self.clock, &importer, &*transport, target)?;
        report.controls_pulled = pulled.controls;
        report.capsule_installed = pulled.capsule_installed;
        report.capsules_sent = pulled.capsules_sent;
        self.copy(&db, &importer, &*transport, target, report);
        // A server without the pull endpoints (6.4a) answers 404: push-only keeps working.
        let pull_failed = pulled.error.filter(|code| *code != "PUSH_404");
        let controls = https::push_controls(
            &db,
            &*transport,
            target,
            &mut self.https.controls_pushed,
            self.config.push_batch,
        )?;
        report.controls_pushed = controls.delivered;
        let mut delivered = if controls.error.is_none() {
            https::deliver_packets(
                &db,
                &*self.clock,
                &*transport,
                target,
                self.config.push_batch,
            )?
        } else {
            controls
        };
        if delivered.error.is_none() {
            if let Some(code) = pull_failed {
                delivered.error = Some(code);
                delivered.halt = pulled.halt;
            }
        }
        report.pushed = delivered.delivered;
        self.https.push.record(
            self.clock.now(),
            delivered.error.is_some(),
            delivered.halt,
            None,
        );
        if let Some(code) = delivered.error {
            report.error = Some(code);
        }
        Ok(())
    }

    /// Full copy (K31): while the vault's read mode is `full`, download and apply what the VDS
    /// sealed. Its own backoff (a failing copy never delays the push); in `cache` mode nothing
    /// is requested and the state is reset, so switching back and forth starts clean. Data
    /// pulled earlier stays in the vault.
    fn copy(
        &mut self,
        db: &Arc<Database>,
        importer: &Importer,
        transport: &dyn PushTransport,
        target: &PushTarget,
        report: &mut TickReport,
    ) {
        use crate::copy;
        if !copy::full_mode(db) {
            self.https.copy.reset();
            return;
        }
        if !self.https.copy.is_due(self.clock.now()) {
            return;
        }
        let round = copy::copy_round(
            db,
            &self.clock,
            importer,
            transport,
            target,
            copy::CopyLimits::default(),
        );
        let round = match round {
            Ok(round) => round,
            Err(error) => {
                report.copy_error = Some(code_of(&error));
                self.https.copy.record(
                    self.clock.now(),
                    true,
                    Halt::Retry(None),
                    Some(self.config.copy_poll),
                );
                return;
            }
        };
        report.copy_imported = round.imported;
        report.copy_error = round.error;
        let _ = copy::record(db, &*self.clock, &round);
        let idle_wait = if round.error.is_none() && round.behind {
            None
        } else {
            Some(self.config.copy_poll)
        };
        self.https.copy.record(
            self.clock.now(),
            round.error.is_some(),
            round.halt,
            idle_wait,
        );
    }

    /// Advance the unfinished baselines chunk by chunk (each chunk is one transaction that
    /// moves the cursor with its rows). A full queue ends the round; the exporter that runs
    /// right after drains it.
    pub(super) fn baseline(&mut self, report: &mut TickReport) -> Result<()> {
        for _ in 0..self.config.baseline_steps {
            if self.stopped() {
                break;
            }
            let pending = self.db.read(sync_state::baseline_pending_sources)?;
            let Some(source_id) = pending.first() else {
                break;
            };
            let at = self.clock.now();
            let step = self
                .db
                .transaction(|c| baseline_step(c, source_id, BASELINE_CHUNK_ROWS, at));
            match step {
                Ok(BaselineProgress::Continue { .. }) | Ok(BaselineProgress::Done { .. }) => {
                    report.baseline_steps += 1;
                }
                Err(StoreError::Outbox(OutboxError::Full { .. })) => {
                    report.error = Some("SYNC_QUEUE_FULL");
                    break;
                }
                Err(error) => return Err(error.into()),
            }
        }
        report.baseline_pending = self.db.read(sync_state::baseline_pending)?;
        Ok(())
    }

    /// K14: advance the pre-join history job chunk by chunk, like [`Self::baseline`]: a full
    /// queue ends the round (the exporter drains it right after), a blocked source waits.
    pub(super) fn history(&mut self, report: &mut TickReport) -> Result<()> {
        for _ in 0..self.config.baseline_steps {
            if self.stopped() {
                break;
            }
            let at = self.clock.now();
            let step = self
                .db
                .transaction(|c| sync_history::step(c, BASELINE_CHUNK_ROWS, at));
            match step {
                Ok(HistoryStep::Continue { .. }) => report.history_steps += 1,
                Ok(HistoryStep::Done) => {
                    report.history_steps += 1;
                    break;
                }
                Ok(HistoryStep::Blocked) => break,
                Err(StoreError::Outbox(OutboxError::Full { .. })) => {
                    report.error = Some("SYNC_QUEUE_FULL");
                    break;
                }
                Err(error) => return Err(error.into()),
            }
        }
        report.history_pending = self.db.read(sync_history::pending)?;
        Ok(())
    }

    /// Owner: every stored control revision goes to `<me>/control/<revision:016>.control`.
    /// Idempotent; a file already holding the same bytes is fine.
    pub(super) fn publish_controls(&mut self, report: &mut TickReport) -> Result<()> {
        let (owner, docs) = self
            .db
            .read(|c| Ok((control::is_owner(c)?, control::documents(c)?)))?;
        if !owner {
            return Ok(());
        }
        let folder = self.folder.as_ref().ok_or(Error::NotEnabled)?;
        for (index, doc) in docs.iter().enumerate() {
            let revision = index as u64 + 1;
            if revision <= self.control_published {
                continue;
            }
            folder.publish_control(revision, doc)?;
            self.control_published = revision;
            report.controls_published += 1;
        }
        Ok(())
    }

    pub(super) fn scan(
        &mut self,
        device: &control::DeviceKeys,
        device_id: &str,
        report: &mut TickReport,
    ) -> Result<()> {
        let db = Arc::clone(&self.db);
        let now = self.clock.now();
        let full = self
            .last_full
            .is_none_or(|at| elapsed_reached(at, now, self.config.full_every));
        let rounds = if full {
            self.config.full_rounds
        } else {
            self.config.scan_rounds
        };
        let keys = DeviceKeys {
            signing_seed: &device.sign_seed,
        };
        let _ = device_id;
        // S-08: pending control documents (a revoke!) are accepted before any data packet
        // of this tick is applied.
        if self.accept_controls(&db, None, report)? {
            self.apply_control_purges(report)?;
        }
        let mut total = self.scan_once(&db, &keys, rounds)?;
        // Control documents found while scanning (normally none left): validate and
        // advance; a new revision can unblock waiting packets, so scan again right away.
        let late = std::mem::take(&mut total.control_files);
        if self.accept_controls(&db, Some(late), report)? {
            self.apply_control_purges(report)?;
            let again = self.scan_once(&db, &keys, rounds)?;
            total.applied += again.applied;
            total.waiting = again.waiting;
            total.rejected = again.rejected;
        }
        report.scanned = true;
        report.applied = total.applied;
        report.waits = total.waiting.len();
        self.applied_total += total.applied as u64;
        self.last_scan = Some(self.clock.now());
        if full {
            self.last_full = self.last_scan;
        }
        Ok(())
    }

    /// Validate and store control documents: `files` found by a data scan, or (`None`)
    /// asked from the folder now, before the data scan. `true` when the chain advanced.
    fn accept_controls(
        &mut self,
        db: &Arc<Database>,
        files: Option<Vec<ControlFile>>,
        report: &mut TickReport,
    ) -> Result<bool> {
        let files = match files {
            Some(files) => files,
            None => {
                let trust = StoredTrust::load(db)?.ok_or(Error::NotEnabled)?;
                let folder = self.folder.as_mut().ok_or(Error::NotEnabled)?;
                folder.scan_controls(&trust)?
            }
        };
        let mut advanced = false;
        for file in files {
            let at = self.clock.now();
            match db.transaction(|c| control::accept_control(c, &file.bytes, at)) {
                Ok(ControlOutcome::Advanced { .. }) => {
                    advanced = true;
                    report.controls_accepted += 1;
                }
                Ok(ControlOutcome::Fork) => report.fork = true,
                Ok(_) => {}
                Err(_) => {
                    report.controls_rejected += 1;
                    if let Some(folder) = self.folder.as_mut() {
                        folder.mark_control_rejected(&file.bytes);
                    }
                }
            }
        }
        Ok(advanced)
    }

    fn scan_once(
        &mut self,
        db: &Database,
        keys: &DeviceKeys<'_>,
        rounds: usize,
    ) -> Result<ScanReport> {
        let trust = StoredTrust::load(db)?.ok_or(Error::NotEnabled)?;
        let folder = self.folder.as_mut().ok_or(Error::NotEnabled)?;
        let mut scan = folder.sync(db, &trust, keys, rounds)?;
        if let Some(head) = scan.own_remote_head.take() {
            self.remote = Some(head);
        }
        Ok(scan)
    }
}
