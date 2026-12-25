//! The request boundary and the router.
//!
//! Order is part of the contract (API §3.1): security headers → Host check → public timeline
//! admission → lock → media read admission → body limits → routing/handler → policy ACK
//! barrier. Unknown paths (including `/openapi.json`, decision G3) are `404`, other methods
//! `405` with `Allow`. An internal failure is a fixed `500` (`404` under `/public/`).
mod boundary;
mod dispatch;
mod policy;
mod table;
#[cfg(test)]
mod tests;

pub use boundary::Abort;
pub use table::{route_body_limit, route_inventory};

#[cfg(test)]
pub(crate) use policy::Route;
pub(crate) use policy::{AppAccess, Auth, RoutePolicy};
#[cfg(test)]
pub(crate) use table::{policy, route_policy, route_stage_gate, TABLE};

use crate::cors;
use crate::http::resolve_client;
use crate::review_routes;
use crate::scrobble;
use crate::sessions::host_ok;
use crate::state::{AppState, Config};
use crate::util::{latin1, percent_decode, set_header, Resp};
use crate::webapp;
use axum::body::Body;
use axum::http::{header, Request};
use kapi_store::Vault;
use std::net::IpAddr;
use std::sync::Arc;

#[derive(Clone)]
pub struct App {
    pub state: Arc<AppState>,
}

impl App {
    pub fn new(vault: Arc<Vault>, config: Config) -> Self {
        Self {
            state: AppState::new(vault, config),
        }
    }

    /// Handles one request. Always secured headers; `Err` means "drop the connection".
    pub async fn handle(
        &self,
        request: Request<Body>,
        peer: Option<IpAddr>,
    ) -> Result<Resp, Abort> {
        let method = request.method().as_str().to_owned();
        let path = percent_decode(request.uri().path(), false);
        let panel = path == "/panel" || path.starts_with("/panel/");
        let web_app = path == "/app" || path.starts_with("/app/");
        let reviews_showcase = path == "/reviews" || path.starts_with("/reviews/");
        let matched = table::match_route(&method, &path);
        let mutation = matched.policy_mutation();
        let client = resolve_client(
            peer,
            request.headers(),
            &self.state.cfg.network.trusted_proxies,
            &self.state.cfg.network.trusted_proxy_nets,
        );
        let https = client.scheme == "https";
        // 6.8: CORS exists only on `/public/*` and only while an allowlist is configured.
        let allowed_origins = &self.state.cfg.network.public_cors_origins;
        let cors_active = path.starts_with("/public/") && !allowed_origins.is_empty();
        let cors_origin = cors_active
            .then(|| cors::allowed_origin(request.headers(), allowed_origins))
            .flatten();
        // A preflight is answered from its headers alone (no vault, no admission slot); the Host
        // allowlist still applies to it.
        let preflight = (cors_active && method == "OPTIONS")
            .then(|| cors::preflight(request.headers(), allowed_origins))
            .flatten()
            .map(|answer| {
                let hosts: Vec<String> = request
                    .headers()
                    .get_all(header::HOST)
                    .iter()
                    .map(|v| latin1(v.as_bytes()))
                    .collect();
                if host_ok(&hosts, &self.state.cfg.network.allowed_hosts) {
                    answer
                } else {
                    boundary::reject(400, &[])
                }
            });
        let mut response = match preflight {
            Some(answer) => answer,
            None => {
                let mut response = boundary::run(
                    &self.state,
                    request,
                    &client,
                    &method,
                    &path,
                    panel,
                    matched,
                )
                .await?;
                if cors_active {
                    // data and error answers alike, so a page can tell a 404/429 from a blocked read
                    cors::decorate(&mut response, cors_origin.as_deref());
                }
                response
            }
        };
        if path.starts_with(scrobble::PREFIX) {
            scrobble::finish(&mut response);
        }
        boundary::secure(&mut response, panel);
        if https {
            set_header(
                &mut response,
                "strict-transport-security",
                "max-age=31536000",
            );
        }
        if web_app {
            webapp::app_headers(&mut response);
        }
        if reviews_showcase {
            review_routes::showcase_headers(&mut response);
        }
        if mutation {
            // The mutation (including a vault lock) has ALREADY run. Drain earlier SSE writes
            // concurrently before its ACK; on timeout abort the connection instead.
            self.state
                .policy_sends
                .drain()
                .await
                .map_err(Abort::Barrier)?;
        }
        Ok(response)
    }
}
