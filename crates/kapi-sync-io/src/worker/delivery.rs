use super::{elapsed_reached, SyncWorker, TickReport};
use crate::error::{Error, Result};
use crate::exporter::{ExportConfig, Exporter, Keys};
use crate::folder::FolderSync;
use crate::stored_trust::StoredTrust;
use kapi_store::sync_control as control;
use kapi_store::sync_history;
use kapi_store::sync_pairing::{self as pairing, ExportKey};
use kapi_store::sync_state::{self, PushTarget};
use kapi_store::Database;
use kapi_sync::control::Status;
use kapi_sync::packet::packet_key;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

/// The three concrete delivery modes a tick can run in.
/// Conflicting or incomplete flag combinations (`push_target`, `gate.folder`, `serve_packets`)
/// are collapsed at this single boundary via [`DeliveryMode::resolve`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DeliveryMode {
    Folder(String),
    Https(PushTarget),
    Serve,
}

impl DeliveryMode {
    pub(super) fn resolve(
        target: Option<PushTarget>,
        folder: Option<String>,
        serve_packets: bool,
    ) -> Option<Self> {
        if let Some(target) = target {
            Some(Self::Https(target))
        } else if let Some(path) = folder {
            Some(Self::Folder(path))
        } else if serve_packets {
            Some(Self::Serve)
        } else {
            None
        }
    }
}

trait DeliveryAdapter {
    fn required_receivers(
        &self,
        db: &Database,
        trust: &StoredTrust,
        device_id: &str,
    ) -> Result<Vec<String>>;

    fn deliver(
        &self,
        worker: &mut SyncWorker,
        db: &Arc<Database>,
        device: &control::DeviceKeys,
        device_id: &str,
        trust: &StoredTrust,
        report: &mut TickReport,
    ) -> Result<()>;
}

struct FolderAdapter {
    path: String,
}

impl DeliveryAdapter for FolderAdapter {
    fn required_receivers(
        &self,
        db: &Database,
        trust: &StoredTrust,
        device_id: &str,
    ) -> Result<Vec<String>> {
        let left = db.read(kapi_store::sync_leave::left_devices)?;
        Ok(trust
            .state()
            .devices()
            .filter(|d| {
                d.status == Status::Active
                    && d.device_id != device_id
                    && !left.contains(&d.device_id)
            })
            .map(|d| d.device_id.clone())
            .collect())
    }

    fn deliver(
        &self,
        worker: &mut SyncWorker,
        db: &Arc<Database>,
        device: &control::DeviceKeys,
        device_id: &str,
        _trust: &StoredTrust,
        report: &mut TickReport,
    ) -> Result<()> {
        worker.ensure_folder(&self.path, device_id)?;
        worker.publish_controls(report)?;
        let published = worker
            .folder
            .as_ref()
            .ok_or(Error::NotEnabled)?
            .publish_pending(db)?;
        report.published = published.len();
        if worker.stopped() {
            return Ok(());
        }
        let now = worker.clock.now();
        let due = worker
            .last_scan
            .is_none_or(|at| elapsed_reached(at, now, worker.config.scan_every));
        if due {
            worker.scan(device, device_id, report)?;
        }
        Ok(())
    }
}

struct HttpsAdapter {
    target: PushTarget,
}

impl DeliveryAdapter for HttpsAdapter {
    fn required_receivers(
        &self,
        _db: &Database,
        _trust: &StoredTrust,
        _device_id: &str,
    ) -> Result<Vec<String>> {
        // HTTPS push: the server is the only receiver to wait for.
        Ok(vec![self.target.server_device_id.clone()])
    }

    fn deliver(
        &self,
        worker: &mut SyncWorker,
        _db: &Arc<Database>,
        _device: &control::DeviceKeys,
        _device_id: &str,
        _trust: &StoredTrust,
        report: &mut TickReport,
    ) -> Result<()> {
        worker.push(&self.target, report)
    }
}

struct ServeAdapter;

impl DeliveryAdapter for ServeAdapter {
    fn required_receivers(
        &self,
        _db: &Database,
        _trust: &StoredTrust,
        _device_id: &str,
    ) -> Result<Vec<String>> {
        // VDS serving packets to pulling members: nobody is waited for.
        Ok(Vec::new())
    }

    fn deliver(
        &self,
        _worker: &mut SyncWorker,
        db: &Arc<Database>,
        _device: &control::DeviceKeys,
        device_id: &str,
        trust: &StoredTrust,
        _report: &mut TickReport,
    ) -> Result<()> {
        // Serve mode: sealed packets are already durable in the vault; mark them
        // available and release the outbox.
        db.transaction(|c| kapi_store::sync_outbox::mark_all_sealed_published(c, device_id))?;
        crate::receipt::release_acknowledged(db, device_id, trust, None)?;
        Ok(())
    }
}

impl SyncWorker {
    pub(super) fn release_folder(&mut self) {
        self.folder = None;
        self.root = None;
        self.control_published = 0;
    }

    pub(super) fn ensure_folder(&mut self, path: &str, device_id: &str) -> Result<()> {
        if self.folder.is_some() && self.root.as_deref() == Some(path) {
            return Ok(());
        }
        self.release_folder();
        let folder = FolderSync::open_with(
            Path::new(path),
            device_id,
            Arc::clone(&self.clock),
            self.config.folder.clone(),
        )?;
        self.folder = Some(folder);
        self.root = Some(path.to_owned());
        Ok(())
    }

    pub(super) fn run_mode(&mut self, mode: DeliveryMode, report: &mut TickReport) -> Result<()> {
        match mode {
            DeliveryMode::Folder(path) => self.run(&FolderAdapter { path }, report),
            DeliveryMode::Https(target) => self.run(&HttpsAdapter { target }, report),
            DeliveryMode::Serve => self.run(&ServeAdapter, report),
        }
    }

    /// One round driven through the resolved [`DeliveryAdapter`].
    fn run(&mut self, adapter: &dyn DeliveryAdapter, report: &mut TickReport) -> Result<()> {
        let db = Arc::clone(&self.db);
        let device_id = kapi_store::device::device_id(&db)?;
        report.baseline_pending = db.read(sync_state::baseline_pending)?;
        if report.baseline_pending {
            self.baseline(report)?;
        }
        report.history_pending = db.read(sync_history::pending)?;
        if report.history_pending {
            self.history(report)?;
        }
        if self.stopped() {
            return Ok(());
        }
        let (export, device) =
            db.read(|c| Ok((pairing::export_key(c)?, control::device_keys(c)?)))?;
        let Some(device) = device else {
            return Err(Error::NotEnabled);
        };
        let trust = StoredTrust::load(&db)?.ok_or(Error::NotEnabled)?;
        self.apply_control_purges(report)?;
        self.grant_missing_activitywatch();
        self.grant_missing_sources();
        match export {
            Some(ExportKey::Ready { group_key, .. }) => {
                let others = adapter.required_receivers(&db, &trust, &device_id)?;
                let mut exporter = Exporter::new(
                    Arc::clone(&self.clock),
                    ExportConfig {
                        required_receivers_json: json!(others).to_string(),
                        max_wait: self.config.export_wait,
                        ..ExportConfig::default()
                    },
                );
                exporter.set_remote_head(self.remote.clone());
                let packet = packet_key(&group_key).map_err(Error::from)?;
                report.sealed = exporter
                    .produce_all(
                        &db,
                        &Keys {
                            packet_key: &packet,
                            signing_seed: &device.sign_seed,
                        },
                        false,
                    )?
                    .len();
            }
            Some(ExportKey::WaitKey { .. }) => report.wait_key = true,
            None => return Ok(()),
        }
        if self.stopped() {
            return Ok(());
        }
        adapter.deliver(self, &db, &device, &device_id, &trust, report)
    }
}
