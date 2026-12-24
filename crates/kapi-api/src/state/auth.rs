//! Authorization, CSRF, Host validation, view resolution and SSE policy checks.
use super::{dbf, AppState, Live, UnlockGen};
use crate::http::{Ctx, Fail};
use crate::sessions::{csrf_ok, host_ok};
use kapi_store::tokens::TokenInfo;
use kapi_store::views::View as StoreView;
use kapi_store::Error as StoreError;
use std::collections::BTreeSet;
use std::sync::Arc;

impl AppState {
    // ---- authorization -------------------------------------------------------------------

    pub fn check_host(&self, ctx: &Ctx) -> Result<(), Fail> {
        if host_ok(&ctx.header_all("host"), &self.cfg.network.allowed_hosts) {
            Ok(())
        } else {
            Err(Fail::new(400))
        }
    }

    fn check_csrf(&self, ctx: &Ctx, session: &crate::sessions::Session) -> Result<(), Fail> {
        if ctx.method == "GET" {
            return Ok(());
        }
        let expected = format!(
            "{}://{}",
            ctx.scheme,
            ctx.header("host").unwrap_or_default()
        );
        if csrf_ok(
            ctx.cookie_header().as_deref(),
            crate::sessions::csrf_cookie_name(ctx.scheme == "https"),
            &ctx.header_all("x-kapi-csrf"),
            &ctx.header_all("origin"),
            &expected,
            session,
        ) {
            Ok(())
        } else {
            Err(Fail::new(403))
        }
    }

    /// The reference `authorize`: bearer first (a present `Authorization` header decides alone),
    /// then the panel cookie with CSRF. `scope` or any of `alternatives` must be allowed.
    pub fn authorize(
        &self,
        ctx: &Ctx,
        scope: &str,
        alternatives: &[&str],
    ) -> Result<TokenInfo, Fail> {
        let live = self.require_unlocked()?;
        if ctx.owner_read {
            // 7.6 (K31): the VDS's read-through route verified a paired device's signature;
            // this inner `GET` is the owner view's `read` scope and nothing else.
            let info = TokenInfo {
                id: "vds-read".into(),
                name: "VDS okuma".into(),
                scopes: BTreeSet::from(["read".to_owned()]),
                view: "owner".into(),
                created_at: self.clock(),
                last_used_at: None,
                revoked_at: None,
            };
            return if std::iter::once(scope)
                .chain(alternatives.iter().copied())
                .any(|required| info.allows(required))
            {
                Ok(info)
            } else {
                Err(Fail::new(403))
            };
        }
        let authorization = ctx.header_all("authorization");
        let mut info: Option<TokenInfo> = None;
        if !authorization.is_empty() {
            let parts: Vec<&str> = if authorization.len() == 1 {
                authorization[0].split(' ').collect()
            } else {
                Vec::new()
            };
            if parts.len() == 2 && parts[0].to_lowercase() == "bearer" {
                if self.identity.matches_control(parts[1]) {
                    info = Some(TokenInfo {
                        id: "local-control".into(),
                        name: "Yerel denetim".into(),
                        scopes: BTreeSet::from(["control".to_owned()]),
                        view: "owner".into(),
                        created_at: self.clock(),
                        last_used_at: None,
                        revoked_at: None,
                    });
                } else {
                    info = self.tokens(&live).authenticate(parts[1]).map_err(dbf)?;
                }
            }
        } else {
            let cookie = ctx.cookie(crate::sessions::session_cookie_name(ctx.scheme == "https"));
            if cookie.is_some() {
                self.check_host(ctx)?;
            }
            if let Some(session) = self.panel.sessions.get(cookie.as_deref(), true) {
                self.check_csrf(ctx, &session)?;
                if !self.panel_session_alive(&live, &session) {
                    return Err(Fail::unauthorized());
                }
                info = Some(session.token_info());
            } else {
                // 7.0.4: a view-bound `/app` session (read endpoints only, see webapp.rs)
                info = crate::webapp::principal(self, ctx, &live)?;
            }
        }
        let info = info.ok_or_else(Fail::unauthorized)?;
        if std::iter::once(scope)
            .chain(alternatives.iter().copied())
            .any(|required| info.allows(required))
        {
            Ok(info)
        } else {
            Err(Fail::new(403))
        }
    }

    /// Logout's CSRF check for a live cookie session (`check_csrf` with the session).
    pub fn csrf_for_session(
        &self,
        ctx: &Ctx,
        session: &crate::sessions::Session,
    ) -> Result<(), Fail> {
        self.check_csrf(ctx, session)
    }

    pub fn view_for(&self, live: &Live, info: &TokenInfo) -> Result<StoreView, Fail> {
        match self.views(live).resolve(&info.view) {
            Ok(view) => Ok(view),
            Err(StoreError::ViewMissing) => Err(Fail::new(403)),
            Err(other) => Err(dbf(other)),
        }
    }

    /// The view a read is bound to: `/public/*` is always `public` (never selectable).
    pub fn read_view(&self, ctx: &Ctx) -> Result<(Arc<Live>, TokenInfo, StoreView), Fail> {
        if ctx.is_public() {
            let live = self.live().ok_or_else(|| Fail::new(404))?;
            let resolved = self.views(&live).resolve("public");
            return match resolved {
                Ok(view) => {
                    let info = TokenInfo {
                        id: "public".into(),
                        name: "public".into(),
                        scopes: BTreeSet::new(),
                        view: "public".into(),
                        created_at: self.clock(),
                        last_used_at: None,
                        revoked_at: None,
                    };
                    Ok((live, info, view))
                }
                Err(StoreError::ViewMissing) => Err(Fail::new(404)),
                Err(other) => Err(dbf(other)),
            };
        }
        let info = self.authorize(ctx, "read", &[])?;
        let live = self.require_unlocked()?;
        let view = self.view_for(&live, &info)?;
        Ok((live, info, view))
    }

    /// Grant sessions require a live grant. Removing the grant's sessions also wakes their streams.
    pub(crate) fn panel_session_alive(
        &self,
        live: &Live,
        session: &crate::sessions::Session,
    ) -> bool {
        if let Some(grant) = &session.grant {
            if !crate::panel_grant::session_alive(self, live, grant) {
                self.panel.sessions.remove_grant(grant);
                return false;
            }
        }
        true
    }

    // ---- stream validity -----------------------------------------------------------------

    pub fn stream_valid(&self, identity: &str) -> bool {
        self.with_state(|| {
            let Some(live) = self.live() else {
                return false;
            };
            match identity.strip_prefix("panel:") {
                Some(identity) => self
                    .panel
                    .sessions
                    .by_identity(identity)
                    .is_some_and(|session| self.panel_session_alive(&live, &session)),
                None => self.tokens(&live).allows_read(identity).unwrap_or(false),
            }
        })
    }

    /// The reference `policy_valid`: re-read under the mutex, immediately before any send.
    pub fn policy_valid(
        &self,
        identity: &str,
        gen: UnlockGen,
        revision: u64,
        view: &StoreView,
    ) -> bool {
        self.with_state(|| {
            let Some(live) = self.live() else {
                return false;
            };
            let current_view = if identity.starts_with("panel:") {
                Some("owner".to_owned())
            } else {
                match self.tokens(&live).read_view(identity) {
                    Ok(view) => view,
                    Err(_) => return false,
                }
            };
            let Some(current_view) = current_view else {
                return false;
            };
            self.stream_valid(identity)
                && live.gen == gen
                && live.ingest.privacy_revision() == revision
                && current_view == view.id
                && self
                    .views(&live)
                    .resolve(&current_view)
                    .is_ok_and(|resolved| &resolved == view)
        })
    }
}
