//! Route dispatching, per-route K36/K31/media gates and VDS read-through.
use super::policy::{Route::*, RoutePolicy};
use super::table::{match_route, MatchedPolicy};
use crate::account_routes;
use crate::auth_routes;
use crate::discover_routes as discover;
use crate::export_routes;
use crate::first_run;
use crate::game_scrobble;
use crate::grant_scope::Class as Grant;
use crate::handlers::{self as h, S};
use crate::http::{Ctx, Fail, R};
use crate::image_routes as images;
use crate::ingest_routes as ingest;
use crate::media_routes as media;
use crate::panel;
use crate::review_routes as reviews;
use crate::scrobble;
use crate::settings_routes as settings;
use crate::setup;
use crate::sources_routes as sources;
use crate::stats_routes as stats;
use crate::stream;
use crate::summary_routes as summary;
use crate::sync_push;
use crate::sync_routes as sr;
use crate::vault_session::blocking_ctx as blocking;
use crate::webapp;
use crate::wizard;
use crate::wrapped_routes as wrapped;
use axum::http::{header, HeaderMap};
use http_body_util::BodyExt;
use std::sync::Arc;

/// How long the VDS may take to run one read-through request.
const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// P7-05b: `/v1` media/image reads authenticate first; only then is the shared read budget
/// spent. `/public` requests were already admitted (from their own budget) in `boundary`.
async fn media_slot(
    state: S<'_>,
    ctx: &Arc<Ctx>,
) -> Result<Option<crate::sessions::AdmissionGuard>, Fail> {
    if ctx.is_public() {
        return Ok(None);
    }
    auth_routes::preauthorize(state, ctx, "read").await?;
    match state.media.reads.acquire() {
        Some(slot) => Ok(Some(slot)),
        None => Err(Fail::with(429, "retry-after", "1")),
    }
}

/// K36 deny-by-default for one-click sessions: a request that carries such a session cookie and
/// no `Authorization` header may only call `Allow` routes (and the session-less ones).
fn grant_gate(state: S<'_>, ctx: &Ctx, grant: Grant) -> Result<(), Fail> {
    if ctx.headers.contains_key(header::AUTHORIZATION) {
        return Ok(());
    }
    let Some(cookie) = ctx.cookie(crate::sessions::session_cookie_name(ctx.scheme == "https"))
    else {
        return Ok(());
    };
    let grant_session = state
        .panel
        .sessions
        .get(Some(&cookie), false)
        .is_some_and(|session| session.grant.is_some());
    if grant_session && !matches!(grant, Grant::Allow | Grant::NoSession) {
        return Err(Fail::coded(403, crate::codes::PASSWORD_REQUIRED));
    }
    Ok(())
}

/// `GET /v1/sync/read?p=<target>` (VDS side of K31 cache mode, see `vds_read`).
async fn sync_read(state: S<'_>, ctx: Arc<Ctx>) -> R {
    use crate::vds_read as vr;
    let prepared = blocking(state, &ctx, vr::authenticate).await?;
    let (target, permit) = match prepared {
        Ok(ok) => ok,
        Err(reject) => return sync_push::refuse(&reject),
    };
    let denied = |code: &'static str, status: u16| {
        sync_push::refuse(&kapi_sync_io::Reject::new(status, code))
    };
    let Some((path, query)) = vr::split_target(&target) else {
        return denied("READ_TARGET", 400);
    };
    let (inner_route, params) = match match_route("GET", &path) {
        MatchedPolicy::Handler(row, params) if row.vds_read.is_readable() => (row, params),
        _ => return denied("READ_FORBIDDEN", 403),
    };
    let inner = Arc::new(Ctx {
        method: "GET".to_owned(),
        path,
        query,
        headers: HeaderMap::new(),
        body: bytes::Bytes::new(),
        peer: ctx.peer.clone(),
        scheme: "https",
        params,
        owner_read: true,
        policy: Some(inner_route),
    });
    let answered = tokio::time::timeout(
        READ_TIMEOUT,
        Box::pin(async {
            let response = match dispatch(state, inner, inner_route).await {
                Ok(response) => response,
                Err(fail) => fail.into_response(false),
            };
            let status = response.status().as_u16();
            let body =
                http_body_util::Limited::new(response.into_body(), crate::vds_read::MAX_INNER)
                    .collect()
                    .await
                    .map(|collected| collected.to_bytes());
            (status, body)
        }),
    )
    .await;
    let Ok((status, body)) = answered else {
        return denied("READ_TIMEOUT", 504);
    };
    let Ok(body) = body else {
        return denied("READ_TOO_LARGE", 502);
    };
    permit.spend(body.len());
    Ok(crate::util::raw_json(200, vr::envelope(status, &body)))
}

pub(super) async fn dispatch(state: S<'_>, ctx: Arc<Ctx>, row: &'static RoutePolicy) -> R {
    // K36: a one-click session reaches only the allowlisted routes (decided here, before any
    // handler reads its body or touches the session); login/logout/pages pass untouched
    grant_gate(state, &ctx, row.grant)?;
    // K31 cache mode: an owner's allowlisted read goes through the VDS (and its encrypted copy)
    if ctx.method == "GET"
        && ctx.path.starts_with("/v1/")
        && row.vds_read.is_readable()
        && !ctx.owner_read
    {
        if let Some(answer) = crate::vds_read::through(state, &ctx, row.vds_read.accepts_tz()).await
        {
            return answer;
        }
    }
    let _media_guard = if row.media_slot {
        Some(media_slot(state, &ctx).await?)
    } else {
        None
    };
    match row.route {
        Health => blocking(state, &ctx, h::health).await,
        Identity => blocking(state, &ctx, h::identity).await,
        Unlock => auth_routes::unlock(state, ctx).await,
        Lock => auth_routes::lock(state, ctx).await,
        Status => blocking(state, &ctx, h::status).await,
        Stream => stream::stream_response(state, ctx).await,
        Pause => blocking(state, &ctx, h::pause).await,
        Resume => blocking(state, &ctx, h::resume).await,
        ListSources => blocking(state, &ctx, sources::list_sources).await,
        SourcesHealth => blocking(state, &ctx, sources::sources_health).await,
        GetSource => blocking(state, &ctx, sources::get_source).await,
        PutSource => sources::put_source(state, ctx).await,
        DeleteSourceData => sources::delete_source(state, ctx).await,
        TestSource => sources::test_source(state, ctx).await,
        TraktStatus => sources::trakt_auth(state, ctx, "status").await,
        TraktStart => sources::trakt_auth(state, ctx, "start").await,
        TraktDisconnect => sources::trakt_auth(state, ctx, "disconnect").await,
        Now | PublicNow => blocking(state, &ctx, h::now).await,
        Timeline | PublicTimeline => blocking(state, &ctx, h::timeline).await,
        PanelIndex | PanelIndexSlash => blocking(state, &ctx, panel::index).await,
        PanelAsset => blocking(state, &ctx, panel::asset).await,
        PanelLogin => auth_routes::panel_login(state, ctx).await,
        PanelLogout => blocking(state, &ctx, h::panel_logout).await,
        PanelSession => blocking(state, &ctx, h::panel_session).await,
        PanelGrantEnroll => crate::panel_grant::enroll(state, ctx).await,
        PanelGrantList => blocking(state, &ctx, crate::panel_grant::list).await,
        PanelGrantRevoke => blocking(state, &ctx, crate::panel_grant::revoke).await,
        PanelGrantLogin => crate::panel_grant::login(state, ctx).await,
        PanelGrantRelease => crate::panel_grant::release(state, ctx).await,
        PanelGrantRedeem => blocking(state, &ctx, crate::panel_grant::redeem).await,
        VdsPanelGrantPost => crate::panel_grant::client_enroll(state, ctx).await,
        VdsPanelGrantDelete => crate::panel_grant::client_forget(state, ctx).await,
        VdsPanelLogin => crate::panel_grant::client_login(state, ctx).await,
        AppServe | AppServeSlash | AppServePath => blocking(state, &ctx, webapp::serve).await,
        AppLogin => blocking(state, &ctx, webapp::login).await,
        SetupLogin => blocking(state, &ctx, webapp::setup_login).await,
        LocalLogin => blocking(state, &ctx, webapp::local_login).await,
        LocalLoginRedeem => blocking(state, &ctx, webapp::local_login_redeem).await,
        AppLogout => blocking(state, &ctx, webapp::logout).await,
        AppSession => blocking(state, &ctx, webapp::session).await,
        ListTokens => blocking(state, &ctx, h::list_tokens).await,
        CreateToken => blocking(state, &ctx, h::create_token).await,
        DeleteToken => blocking(state, &ctx, h::delete_token).await,
        ListRules => blocking(state, &ctx, h::list_rules).await,
        AddRule => blocking(state, &ctx, h::add_rule).await,
        DeleteRule => blocking(state, &ctx, h::delete_rule).await,
        Usage | PublicUsage => blocking(state, &ctx, h::usage).await,
        Overview => blocking(state, &ctx, h::overview).await,
        GetDevice => blocking(state, &ctx, h::get_device).await,
        PutDevice => blocking(state, &ctx, h::put_device).await,
        SettingsGet => blocking(state, &ctx, settings::get_settings).await,
        SettingsPut => blocking(state, &ctx, settings::put_settings).await,
        Export => export_routes::export(state, ctx).await,
        Handoff => blocking(state, &ctx, h::get_handoff).await,
        Release => sources::transfer(state, ctx, "release").await,
        Claim => sources::transfer(state, ctx, "claim").await,
        ListViews => blocking(state, &ctx, h::list_views).await,
        CreateView => blocking(state, &ctx, h::create_view).await,
        GetView => blocking(state, &ctx, h::get_view).await,
        UpdateView => blocking(state, &ctx, h::update_view).await,
        DeleteView => blocking(state, &ctx, h::delete_view).await,
        AddViewRule => blocking(state, &ctx, h::add_view_rule).await,
        RemoveViewRule => blocking(state, &ctx, h::remove_view_rule).await,
        MediaConfigGet => blocking(state, &ctx, media::get_media_config).await,
        MediaConfigPut => blocking(state, &ctx, media::put_media_config).await,
        MediaTokenDelete => blocking(state, &ctx, media::delete_media_token).await,
        MediaTmdbTest => media::media_job(state, ctx, media::MediaJobKind::TestTmdb).await,
        MediaIgdbDelete => blocking(state, &ctx, media::delete_igdb_credentials).await,
        MediaIgdbTest => media::media_job(state, ctx, media::MediaJobKind::TestIgdb).await,
        MediaEnrich => media::media_job(state, ctx, media::MediaJobKind::Enrich).await,
        MediaMeta | PublicMediaMeta => media::media_read(state, ctx, false).await,
        MediaEventDetail => blocking(state, &ctx, crate::media_detail::media_detail).await,
        MediaItemDetail => blocking(state, &ctx, crate::catalog_routes::get_item).await,
        MediaItemChildren => blocking(state, &ctx, crate::catalog_routes::get_children).await,
        MediaItemHistory => blocking(state, &ctx, crate::catalog_routes::get_history).await,
        Search => blocking(state, &ctx, crate::catalog_routes::search).await,
        MediaImage | PublicMediaImage => media::media_read(state, ctx, true).await,
        ImageProxy => images::image(state, ctx).await,
        DiscoverImage => images::discover_image(state, ctx).await,
        Summary => summary::get_summary(state, ctx).await,
        SummaryJob => summary::get_job(state, ctx).await,
        SummaryCancel => summary::cancel_job(state, ctx).await,
        StatsSummary => stats::summary(state, ctx).await,
        StatsDetail => stats::detail(state, ctx).await,
        StatsSeries => stats::series(state, ctx).await,
        StatsTop => stats::top(state, ctx).await,
        Wrapped => wrapped::wrapped(state, ctx).await,
        WrappedMonthlyTop => wrapped::monthly_top(state, ctx).await,
        WrappedDayParts => wrapped::day_parts(state, ctx).await,
        WrappedBusiestDays => wrapped::busiest_days(state, ctx).await,
        WrappedGenres => wrapped::genres(state, ctx).await,
        DiscoverContinue => discover::continue_watching(state, ctx).await,
        DiscoverCalendar => discover::calendar(state, ctx).await,
        DiscoverRecommendations => discover::recommendations(state, ctx).await,
        DiscoverSimilar => discover::similar(state, ctx).await,
        DiscoverFollows => discover::list_follows(state, ctx).await,
        FollowPut => blocking(state, &ctx, discover::put_follow).await,
        FollowDelete => blocking(state, &ctx, discover::delete_follow).await,
        ReviewsList => blocking(state, &ctx, reviews::list_reviews).await,
        ReviewGet => blocking(state, &ctx, reviews::get_review).await,
        ReviewPut => blocking(state, &ctx, reviews::put_review).await,
        ReviewDelete => blocking(state, &ctx, reviews::delete_review).await,
        PublicReviews => blocking(state, &ctx, reviews::public_reviews).await,
        ReviewsPage | ReviewsPageSlash => blocking(state, &ctx, reviews::showcase_page).await,
        ReviewsJs => blocking(state, &ctx, reviews::showcase_js).await,
        ReviewsCss => blocking(state, &ctx, reviews::showcase_css).await,
        Title => discover::title(state, ctx).await,
        Productivity => blocking(state, &ctx, h::productivity).await,
        Worklog => blocking(state, &ctx, h::worklog).await,
        SyncStatus => blocking(state, &ctx, sr::status).await,
        SyncEnable => blocking(state, &ctx, sr::enable).await,
        SyncResume => blocking(state, &ctx, sr::resume).await,
        SyncDisable => blocking(state, &ctx, sr::disable).await,
        SyncFolder => blocking(state, &ctx, sr::folder).await,
        SyncInvite => blocking(state, &ctx, sr::invite).await,
        SyncRequest => blocking(state, &ctx, sr::request).await,
        SyncApprove => blocking(state, &ctx, sr::approve).await,
        SyncReject => blocking(state, &ctx, sr::reject).await,
        SyncFinalize => blocking(state, &ctx, sr::finalize).await,
        SyncJoin => crate::pair_auto::join(state, ctx).await,
        SyncJoinCancel => blocking(state, &ctx, sr::join_cancel).await,
        SyncJoinConfirm => blocking(state, &ctx, sr::join_confirm).await,
        SyncJoinFinish => blocking(state, &ctx, sr::join_finish).await,
        SyncJoinStep => crate::pair_auto::join_step(state, ctx).await,
        PairRequest => blocking(state, &ctx, crate::pair_relay::request).await,
        PairStatus => blocking(state, &ctx, crate::pair_relay::status).await,
        PairConfirm => blocking(state, &ctx, crate::pair_relay::confirm).await,
        OnboardingGet => blocking(state, &ctx, crate::onboarding::get).await,
        OnboardingPut => blocking(state, &ctx, crate::onboarding::put).await,
        SyncRevoke => blocking(state, &ctx, sr::revoke).await,
        SyncLeave => blocking(state, &ctx, sr::leave).await,
        SyncLeaveApprove => blocking(state, &ctx, sr::leave_approve).await,
        SyncPushTargetPut => blocking(state, &ctx, sr::push_target_put).await,
        SyncPushTargetDelete => blocking(state, &ctx, sr::push_target_delete).await,
        SyncCapsule => blocking(state, &ctx, sr::capsule).await,
        SyncCapsuleInstall => blocking(state, &ctx, sr::capsule_install).await,
        SyncGrantAw => blocking(state, &ctx, sr::grant_activitywatch).await,
        SyncPushPacket => blocking(state, &ctx, sync_push::packet).await,
        SyncPushControl => blocking(state, &ctx, sync_push::control).await,
        SyncPullHeads
        | SyncPullControl
        | SyncPullKeys
        | SyncPullBundleIndex
        | SyncPullBundleFromIndex
        | SyncPullBundleFrom
        | SyncPullBundle => blocking(state, &ctx, sync_push::pull).await,
        SyncPushCapsule => blocking(state, &ctx, sync_push::capsule).await,
        AccountPassword => blocking(state, &ctx, account_routes::change_password).await,
        AccountRecovery => blocking(state, &ctx, account_routes::rotate_recovery_key).await,
        SetupStatus => match state.first_run() {
            first_run::Stage::ServerCode => setup::status(state, &ctx),
            first_run::Stage::AppFresh
            | first_run::Stage::AppResume
            | first_run::Stage::AppWizard => wizard::status(state, &ctx),
            first_run::Stage::Inactive => Err(Fail::new(404)),
        },
        SetupCreate => match state.first_run() {
            first_run::Stage::ServerCode => setup::create(state, ctx).await,
            first_run::Stage::AppFresh
            | first_run::Stage::AppResume
            | first_run::Stage::AppWizard => wizard::create(state, ctx).await,
            first_run::Stage::Inactive => Err(Fail::new(404)),
        },
        SetupResume => wizard::resume(state, ctx).await,
        SetupEnvironment => blocking(state, &ctx, wizard::environment).await,
        SetupDeviceKey => wizard::device_key(state, ctx).await,
        SetupWizardGet => blocking(state, &ctx, wizard::wizard_get).await,
        SetupWizardPut => blocking(state, &ctx, wizard::wizard_put).await,
        SetupFinish => wizard::finish(state, ctx).await,
        DeviceKeyGet => blocking(state, &ctx, crate::device_key::device_key_status).await,
        DeviceKeyPost => crate::device_key::repair_device_key(state, ctx).await,
        UpdateGet => blocking(state, &ctx, crate::update_routes::get).await,
        UpdatePut => blocking(state, &ctx, crate::update_routes::put).await,
        UpdateCheck => blocking(state, &ctx, crate::update_routes::check).await,
        VdsGet => blocking(state, &ctx, sr::vds).await,
        VdsReadModeGet => blocking(state, &ctx, sr::read_mode_get).await,
        VdsReadModePut => blocking(state, &ctx, sr::read_mode_put).await,
        VdsCopyDelete => blocking(state, &ctx, sr::copy_delete).await,
        SyncRead => sync_read(state, ctx).await,
        ScrobbleSubmit => scrobble::submit_listens(state, ctx).await,
        ScrobbleValidate => blocking(state, &ctx, scrobble::validate_token).await,
        ScrobbleListens => blocking(state, &ctx, scrobble::user_listens).await,
        ScrobblePlayingNow => blocking(state, &ctx, scrobble::user_playing_now).await,
        GameScrobbleSubmit => game_scrobble::submit(state, ctx).await,
        GameScrobbleValidate => blocking(state, &ctx, game_scrobble::validate).await,
        IngestEvent => blocking(state, &ctx, ingest::submit_event).await,
        IngestBatch => blocking(state, &ctx, ingest::submit_batch).await,
        IngestNow => ingest::submit_now(state, ctx).await,
        ChangesList => blocking(state, &ctx, crate::changes_routes::list_changes).await,
        WebhooksList => blocking(state, &ctx, crate::changes_routes::list_webhooks).await,
        WebhooksCreate => blocking(state, &ctx, crate::changes_routes::create_webhook).await,
        WebhooksDelete => blocking(state, &ctx, crate::changes_routes::delete_webhook).await,
        SystemHealth => blocking(state, &ctx, crate::system_routes::health).await,
        SystemStorage => blocking(state, &ctx, crate::system_routes::storage).await,
        SystemJobs => blocking(state, &ctx, crate::system_routes::jobs).await,
        SystemMetrics => blocking(state, &ctx, crate::system_routes::metrics).await,
        BackupsList => blocking(state, &ctx, crate::system_routes::list_backups).await,
        BackupsCreate => crate::system_routes::create_backup(state, ctx).await,
        BackupsVerify => crate::system_routes::verify_backup(state, ctx).await,
    }
}
