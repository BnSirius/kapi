//! Glue between `kapi-store` views/queries and the pure `kapi-views` filtering (R3).
//!
//! Fail closed: a view that cannot be converted is a 500, never "show everything".
use crate::http::Fail;
use kapi_model::Event;
use kapi_store::queries::ViewPolicy;
use kapi_store::views::View as StoreView;
use kapi_store::Database;
use serde_json::Value;

pub type KView = kapi_views::View;

pub fn kview(view: &StoreView) -> Result<KView, Fail> {
    KView::from_value(&view.payload()).map_err(|_| Fail::new(500))
}

/// `ViewPolicy` backed by one already-converted view (the `view` argument is ignored: it is
/// the same view by construction, and converting per scanned row would be 4096 conversions).
pub struct Policy(pub KView);

impl ViewPolicy for Policy {
    fn event_allowed(&self, _view: &StoreView, event: &Event) -> bool {
        self.0.event_allowed(&event.to_value())
    }
    fn usage_allowed(&self, _view: &StoreView, kind: &str, name: &str) -> bool {
        self.0.usage_allowed(kind, name)
    }
    fn productivity_allowed(&self, _view: &StoreView, payload: &Value) -> bool {
        self.0.productivity_allowed(payload)
    }
}

/// Trusted device name for `identity` (`None` when unknown).
pub fn device_name(db: &Database, identity: &str) -> Option<String> {
    db.read(|c| {
        c.one("SELECT name FROM devices WHERE id = ?", [identity], |r| {
            r.get::<_, String>(0)
        })
    })
    .ok()
    .flatten()
}

/// `device_fields`: `{"device_name": …}` only when the view opts in and the device is known.
pub fn device_fields(db: &Database, view: &KView, identity: Option<&str>) -> Option<String> {
    if !view.show_device_names {
        return None;
    }
    let name = device_name(db, identity?)?;
    view.device_name(Some(&name)).map(str::to_owned)
}
