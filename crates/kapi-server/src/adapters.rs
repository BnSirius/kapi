//! Production wiring of the HTTP layer's seams (`kapi_api::runner`) to the source runner and
//! the media service of `kapi-sources`. Pure delegation: no behavior lives here.
use crate::Role;
use kapi_api::discover_routes::{DiscoverCall, DiscoverFail, DiscoveryBackend, TitleKind};
use kapi_api::runner::{
    BoxFuture, ImageBackend, ImageData, ImageFail, ImageRef, MediaBackend, MediaFail, MediaPlan,
    Opaque, RunnerFactory, SourceFail, SourceHost,
};
use kapi_sources::discover::{self, Discovery};
use kapi_sources::error::RunnerError;
use kapi_sources::image_proxy::{self, ImageError, ImageProxy};
use kapi_sources::media::{
    EnrichPlan, EnrichTask, Fetched, JobError, MediaService, PinnedTransport, TestTask,
};
use kapi_sources::runner::{default_sources, SourceRunner};
use kapi_sources::source::real_sleeper;
use kapi_sources::ReqwestTransport;
use kapi_store::Database;
use serde_json::{json, Value};
use std::sync::Arc;

/// `RunnerError` → the wire-level failure class the handlers map to a status code.
pub fn source_fail(error: RunnerError) -> SourceFail {
    match error {
        RunnerError::Conflict(_) => SourceFail::Conflict,
        RunnerError::Timeout => SourceFail::Timeout,
        RunnerError::Suspended => SourceFail::Suspended,
        RunnerError::Reason(reason) => SourceFail::Reason(reason),
        RunnerError::Value(_) | RunnerError::Store(_) => match error.refusal() {
            Some((detail, reason)) => SourceFail::Field { detail, reason },
            None => SourceFail::Invalid,
        },
    }
}

pub struct RunnerHost(pub Arc<SourceRunner>);

impl SourceHost for RunnerHost {
    fn available(&self) -> Vec<String> {
        self.0.available()
    }
    fn status(&self) -> Value {
        self.0.status_value().unwrap_or_else(|_| json!({}))
    }
    fn settings(&self, name: &str) -> Value {
        self.0.get_settings(name).unwrap_or(Value::Null)
    }
    fn ownership(&self, name: &str) -> Option<Value> {
        self.0.ownership(name).ok()
    }
    fn set_settings(&self, name: &str, settings: &Value) -> Result<(), SourceFail> {
        self.0
            .set_settings(name, settings)
            .map(|_| ())
            .map_err(source_fail)
    }
    fn set_settings_replacing(
        &self,
        name: &str,
        settings: &Value,
    ) -> Result<Vec<String>, SourceFail> {
        self.0
            .set_settings_replacing(name, settings, true)
            .map(|(_, closed)| closed)
            .map_err(source_fail)
    }
    fn reload<'a>(&'a self, name: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let _ = self.0.reload(name).await;
        })
    }
    fn purge(&self, name: &str) -> usize {
        self.0.purge(name).unwrap_or(0)
    }
    fn test_connection<'a>(
        &'a self,
        name: &'a str,
        candidate: Value,
    ) -> Option<BoxFuture<'a, Result<Value, SourceFail>>> {
        Some(Box::pin(async move {
            self.0
                .test_connection(name, &candidate)
                .await
                .map_err(source_fail)
        }))
    }
    fn source_auth<'a>(
        &'a self,
        name: &'a str,
        action: &'a str,
    ) -> Option<BoxFuture<'a, Result<Value, SourceFail>>> {
        Some(Box::pin(async move {
            self.0.source_auth(name, action).await.map_err(source_fail)
        }))
    }
    fn transfer<'a>(
        &'a self,
        name: &'a str,
        action: &'a str,
        value: Value,
    ) -> Option<BoxFuture<'a, Result<Value, SourceFail>>> {
        Some(Box::pin(async move {
            let done = match (action, &value) {
                ("release", Value::String(target)) => self.0.release(name, target).await,
                ("claim", record) => self.0.claim(name, record).await,
                _ => return Err(SourceFail::Invalid),
            };
            done.map_err(source_fail)
        }))
    }
    fn start(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let _ = self.0.start().await;
        })
    }
    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let _ = self.0.stop().await;
        })
    }
}

/// Every collector over the real (rustls, no proxy, bounded) transport. `None` when the
/// TLS client cannot be built: the sources endpoints then answer as without a runner.
pub fn runner_factory() -> Option<RunnerFactory> {
    runner_factory_for(Role::Desktop)
}

/// [`runner_factory`] for a role: the server role leaves out the collectors that read the
/// local machine (see [`Role::allows_source`]).
pub fn runner_factory_for(role: Role) -> Option<RunnerFactory> {
    let transport = ReqwestTransport::shared().ok()?;
    Some(Arc::new(move |db: Arc<Database>, ingest, clock| {
        let host = RunnerHost(Arc::new(SourceRunner::new(
            Arc::clone(&db),
            ingest,
            clock,
            transport.clone(),
            real_sleeper(),
            default_sources()
                .into_iter()
                .filter(|source| role.allows_source(source.name()))
                .collect(),
        )));
        if role == Role::Server {
            Arc::new(ServerRoleHost { inner: host, db }) as Arc<dyn SourceHost>
        } else {
            Arc::new(host) as Arc<dyn SourceHost>
        }
    }))
}

/// K5: the server role lists the machine-local collectors (ActivityWatch, SuperProductivity)
/// as disabled sources. They are never registered with the runner, so nothing collects and no
/// ActivityWatch connection is ever attempted; their events only arrive by sync.
pub struct ServerRoleHost {
    inner: RunnerHost,
    db: Arc<Database>,
}

impl ServerRoleHost {
    fn local(name: &str) -> bool {
        Role::local_only_sources().contains(&name)
    }
}

impl SourceHost for ServerRoleHost {
    fn available(&self) -> Vec<String> {
        let mut names = self.inner.available();
        names.extend(Role::local_only_sources().iter().map(|n| (*n).to_owned()));
        names
    }
    fn status(&self) -> Value {
        let mut status = self.inner.status();
        if let Some(map) = status.as_object_mut() {
            for name in Role::local_only_sources() {
                map.insert(
                    name.to_owned(),
                    json!({"name": name, "enabled": false, "state": "off", "reason": "server_role"}),
                );
            }
        }
        status
    }
    fn settings(&self, name: &str) -> Value {
        if Self::local(name) {
            return json!({});
        }
        self.inner.settings(name)
    }
    fn ownership(&self, name: &str) -> Option<Value> {
        if Self::local(name) {
            return kapi_store::ownership::describe(&self.db, name).ok();
        }
        self.inner.ownership(name)
    }
    fn server_role_disabled(&self, name: &str) -> Option<Value> {
        if !Self::local(name) {
            return None;
        }
        // "Synced" = a device (not this server) owns the source, i.e. its data can arrive.
        let synced = kapi_store::ownership::ownership(&self.db, name)
            .ok()
            .and_then(|v| v.get("owner").and_then(Value::as_str).map(str::to_owned))
            .is_some_and(|owner| owner != "server");
        Some(json!({"synced": synced}))
    }
    fn set_settings(&self, name: &str, settings: &Value) -> Result<(), SourceFail> {
        if Self::local(name) {
            return Err(SourceFail::Invalid);
        }
        self.inner.set_settings(name, settings)
    }
    fn set_settings_replacing(
        &self,
        name: &str,
        settings: &Value,
    ) -> Result<Vec<String>, SourceFail> {
        if Self::local(name) {
            return Err(SourceFail::Invalid);
        }
        self.inner.set_settings_replacing(name, settings)
    }
    fn reload<'a>(&'a self, name: &'a str) -> BoxFuture<'a, ()> {
        if Self::local(name) {
            return Box::pin(async {});
        }
        self.inner.reload(name)
    }
    fn purge(&self, name: &str) -> usize {
        if Self::local(name) {
            return 0;
        }
        self.inner.purge(name)
    }
    fn test_connection<'a>(
        &'a self,
        name: &'a str,
        candidate: Value,
    ) -> Option<BoxFuture<'a, Result<Value, SourceFail>>> {
        if Self::local(name) {
            return None;
        }
        self.inner.test_connection(name, candidate)
    }
    fn source_auth<'a>(
        &'a self,
        name: &'a str,
        action: &'a str,
    ) -> Option<BoxFuture<'a, Result<Value, SourceFail>>> {
        if Self::local(name) {
            return None;
        }
        self.inner.source_auth(name, action)
    }
    fn transfer<'a>(
        &'a self,
        name: &'a str,
        action: &'a str,
        value: Value,
    ) -> Option<BoxFuture<'a, Result<Value, SourceFail>>> {
        if Self::local(name) {
            return None;
        }
        self.inner.transfer(name, action, value)
    }
    fn start(&self) -> BoxFuture<'_, ()> {
        self.inner.start()
    }
    fn stop(&self) -> BoxFuture<'_, ()> {
        self.inner.stop()
    }
}

fn fail(error: JobError) -> MediaFail {
    match error {
        JobError::RateLimited => MediaFail::RateLimited,
        JobError::Other(_) => MediaFail::Other,
    }
}

/// The blocking seam of the media handlers: owner jobs run on the blocking pool, so the
/// async service is driven to completion on the ambient runtime handle.
pub struct MediaAdapter(pub MediaService);

impl MediaAdapter {
    fn run<T>(
        &self,
        work: impl std::future::Future<Output = Result<T, JobError>>,
    ) -> Result<T, MediaFail> {
        let handle = tokio::runtime::Handle::try_current().map_err(|_| MediaFail::Other)?;
        handle.block_on(work).map_err(fail)
    }
}

fn downcast<T: 'static>(opaque: Opaque) -> Result<T, MediaFail> {
    opaque
        .downcast::<T>()
        .map(|boxed| *boxed)
        .map_err(|_| MediaFail::Other)
}

impl MediaBackend for MediaAdapter {
    fn plan_test(&self, db: &Database) -> Result<Opaque, MediaFail> {
        self.0
            .plan_test(db)
            .map(|task| Box::new(task) as Opaque)
            .map_err(fail)
    }
    fn fetch_test(&self, task: Opaque) -> Result<Value, MediaFail> {
        let task: TestTask = downcast(task)?;
        self.run(self.0.fetch_test(task))
    }
    fn plan_enrich(
        &self,
        db: &Database,
        key: &str,
        target: &Value,
    ) -> Result<MediaPlan, MediaFail> {
        match self.0.plan_enrich(db, key, target).map_err(fail)? {
            EnrichPlan::Ready(value) => Ok(MediaPlan::Ready(value)),
            EnrichPlan::Fetch(task) => Ok(MediaPlan::Fetch(Box::new(*task))),
        }
    }
    fn fetch_enrich(&self, task: Opaque) -> Result<Opaque, MediaFail> {
        let task: EnrichTask = downcast(task)?;
        let handle = tokio::runtime::Handle::try_current().map_err(|_| MediaFail::Other)?;
        Ok(Box::new(handle.block_on(self.0.fetch_enrich(task))))
    }
    fn commit_enrich(&self, db: &Database, fetched: Opaque) -> Result<Value, MediaFail> {
        let fetched: Fetched = downcast(fetched)?;
        self.0.commit_enrich(db, fetched).map_err(fail)
    }
}

pub fn media_backend() -> Option<Arc<dyn MediaBackend>> {
    let transport = PinnedTransport::shared().ok()?;
    Some(Arc::new(MediaAdapter(MediaService::new(transport))))
}

/// Image proxy (7.0.3): the pinned (global-address-only) transport, a RAM-only LRU cache and
/// a fetch gate, all inside `kapi-sources`; this adapter only maps the neutral types.
pub struct ImageAdapter(ImageProxy);

impl ImageBackend for ImageAdapter {
    fn fetch(&self, reference: ImageRef) -> BoxFuture<'_, Result<ImageData, ImageFail>> {
        Box::pin(async move {
            let reference = match reference {
                ImageRef::Tmdb(path) => image_proxy::ImageRef::Tmdb(path),
                ImageRef::CoverArt(id) => image_proxy::ImageRef::CoverArt(id),
                ImageRef::Steam(appid) => image_proxy::ImageRef::Steam(appid),
                ImageRef::LastFm(file) => image_proxy::ImageRef::LastFm(file),
            };
            match self.0.get(&reference).await {
                Ok(image) => Ok(ImageData {
                    content_type: image.content_type,
                    bytes: image.bytes,
                }),
                Err(ImageError::Invalid) => Err(ImageFail::Invalid),
                Err(ImageError::NotFound) => Err(ImageFail::NotFound),
                Err(ImageError::Busy) => Err(ImageFail::Busy),
                Err(ImageError::Upstream) => Err(ImageFail::Upstream),
            }
        })
    }
}

pub fn image_backend() -> Option<Arc<dyn ImageBackend>> {
    let transport = PinnedTransport::shared().ok()?;
    Some(Arc::new(ImageAdapter(ImageProxy::new(
        transport,
        image_proxy::Limits::default(),
    ))))
}

/// Discovery (7.0.2): the pinned (global-address-only) transport plus the request budget and
/// RAM cache of `kapi-sources::discover`; this adapter only maps the neutral types.
pub struct DiscoveryAdapter(Discovery);

fn discover_kind(kind: TitleKind) -> discover::Kind {
    match kind {
        TitleKind::Movie => discover::Kind::Movie,
        TitleKind::Show => discover::Kind::Show,
    }
}

impl DiscoveryBackend for DiscoveryAdapter {
    fn fetch(&self, token: &str, call: DiscoverCall) -> BoxFuture<'_, Result<Value, DiscoverFail>> {
        let token = token.to_owned();
        Box::pin(async move {
            let call = match call {
                DiscoverCall::Recommendations { kind, id } => discover::Call::Recommendations {
                    kind: discover_kind(kind),
                    id,
                },
                DiscoverCall::Similar { kind, id } => discover::Call::Similar {
                    kind: discover_kind(kind),
                    id,
                },
                DiscoverCall::Show { id } => discover::Call::Show { id },
                DiscoverCall::Movie { id } => discover::Call::Movie { id },
            };
            self.0.get(&token, call).await.map_err(|error| match error {
                discover::DiscoverError::NotFound => DiscoverFail::NotFound,
                discover::DiscoverError::Busy => DiscoverFail::Busy,
                discover::DiscoverError::Budget { retry_after_s } => {
                    DiscoverFail::Budget { retry_after_s }
                }
                discover::DiscoverError::Upstream => DiscoverFail::Upstream,
            })
        })
    }
}

pub fn discovery_backend() -> Option<Arc<dyn DiscoveryBackend>> {
    let transport = PinnedTransport::shared().ok()?;
    Some(Arc::new(DiscoveryAdapter(Discovery::new(
        transport,
        discover::Limits::default(),
    ))))
}
