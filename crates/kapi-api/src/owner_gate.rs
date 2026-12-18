//! Unified owner-view authorization gate (`OwnerGate`).
use crate::http::{Ctx, Fail};
use crate::state::{AppState, Live};
use kapi_store::tokens::TokenInfo;
use kapi_store::views::View as StoreView;
use std::sync::Arc;

/// Status returned when an authenticated caller with sufficient scope does not hold the `owner`
/// view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerDenied {
    /// Standard owner-only control/sync/admin routes (`403`).
    Forbidden,
    /// Media/settings/export/follow routes that hide existence from restricted views (`404`).
    NotFound,
}

impl OwnerDenied {
    fn fail(self) -> Fail {
        match self {
            Self::Forbidden => Fail::new(403),
            Self::NotFound => Fail::new(404),
        }
    }
}

/// Verified owner access under the API mutex.
pub struct OwnerAccess {
    pub live: Arc<Live>,
    pub info: TokenInfo,
    pub view: Option<StoreView>,
}

/// Single policy gate for owner-bound routes (`owner` view + required scope + unlocked vault).
pub struct OwnerGate;

impl OwnerGate {
    /// Authorizes `scope` (or `alternatives`), requires an unlocked vault, and enforces
    /// `view == "owner"` according to `denied`.
    ///
    /// Must run under the API mutex (`state.with_state`).
    pub fn require(
        state: &AppState,
        ctx: &Ctx,
        scope: &str,
        alternatives: &[&str],
        denied: OwnerDenied,
    ) -> Result<OwnerAccess, Fail> {
        let info = state.authorize(ctx, scope, alternatives)?;
        let live = state.require_unlocked()?;
        let view = match denied {
            OwnerDenied::Forbidden => {
                if info.view != "owner" {
                    return Err(denied.fail());
                }
                None
            }
            OwnerDenied::NotFound => {
                let view = state.view_for(&live, &info)?;
                if view.id != "owner" {
                    return Err(denied.fail());
                }
                Some(view)
            }
        };
        Ok(OwnerAccess { live, info, view })
    }

    pub fn admin(state: &AppState, ctx: &Ctx, denied: OwnerDenied) -> Result<OwnerAccess, Fail> {
        Self::require(state, ctx, "admin", &[], denied)
    }
}
