//! `kapi sync …` (step 5.9, mode C, folder transport). Every subcommand opens the vault like
//! the other commands (password prompt), never takes a secret on the command line and prints
//! only fixed Turkish text, ids, counters and fingerprints. Nothing here touches the sync
//! folder except creating the directory the user named in `enable`/`join`.
//!
//! The pairing is a copy-paste dance of five messages (see `docs/SENKRON-KULLANIM.md`):
//!
//! | step | device | command | reads | prints |
//! |------|--------|---------|-------|--------|
//! | 1 | owner | `sync invite` | | invite + owner fingerprint |
//! | 2 | new | `sync join --folder DIR` | invite, owner fingerprint typed by the human | request + own fingerprints |
//! | 3 | owner | `sync approve` | request, new device fingerprint typed by the human | offer |
//! | 4 | new | `sync join-confirm` | offer | confirm |
//! | 5 | owner | `sync finalize` | confirm | complete |
//! | 6 | new | `sync join-finish` | complete | (joined) |
//!
//! Messages are read with the hidden prompt (the invite carries a secret code); fingerprints
//! and answers with the visible one. `--input FILE` reads a message from a file instead
//! (a terminal cannot paste a line longer than 4 KiB, a long control chain can be larger).
use crate::cli_parse::SyncAction;
use crate::{open, prompt_secret, CliError, Env, Opened, Outcome};
use kapi_model::Utc;
use kapi_store::sync_control as control;
use kapi_store::sync_leave as leave;
use kapi_store::sync_pairing as pairing;
use kapi_store::sync_state;
use kapi_store::Error as StoreError;
use std::io::Write;
use std::path::Path;
use zeroize::Zeroizing;

const SYNC_OFF: &str = "Bu kasada senkron kapalı. Önce `kapi sync enable` (owner) veya `kapi sync join` (ikinci cihaz) çalıştır.";

/// Eight groups of eight hex characters: easy to compare by eye, accepted back as typed
/// (the store ignores case, spaces, `-` and `:`).
fn grouped(hex: &str) -> String {
    hex.as_bytes()
        .chunks(8)
        .map(|c| String::from_utf8_lossy(c).to_ascii_uppercase())
        .collect::<Vec<_>>()
        .join(" ")
}

fn said(env: &mut Env, text: &str) {
    let _ = writeln!(env.out, "{text}");
}

pub(crate) fn pair_message(code: &str) -> &'static str {
    match code {
        "PAIR_FORMAT" => "Mesaj biçimi geçersiz; satırın tamamını, olduğu gibi yapıştır.",
        "PAIR_CHECKSUM" => "Mesajda yazım hatası var (sağlama toplamı tutmuyor); yeniden kopyala.",
        "PAIR_EXPIRED" => "Davetin süresi dolmuş; owner cihazda yeni davet oluştur.",
        "PAIR_MISMATCH" | "PAIR_FINGERPRINT" => {
            "Parmak izi eşleşmedi; eşleştirme ilerletilmedi (başarısız deneme sayıldı)."
        }
        "PAIR_NOT_OWNER" => "Bu cihaz senkron grubunun owner'ı değil.",
        "PAIR_LIVE_EXISTS" => {
            "Zaten açık bir davet var; onu bitir, reddet veya süresinin dolmasını bekle."
        }
        "PAIR_CONTROL_FORK" => "Kontrol zincirinde çatallanma var; yeni cihaz eklenemez.",
        "PAIR_STATE" | "PAIR_PHASE" => "Eşleştirme bu adımda değil; adım sırasını kontrol et.",
        "PAIR_UNKNOWN" | "PAIR_NO_JOIN" => "Bu mesaja karşılık gelen açık bir eşleştirme yok.",
        "PAIR_ALREADY_GROUPED" => "Bu kasa zaten bir senkron grubunda.",
        "PAIR_DEVICE_EXISTS" => "Bu cihaz kimliği grupta zaten kayıtlı (iptal edilmiş olabilir).",
        "PAIR_STALE" => "Arada kontrol zinciri değişti; eşleştirmeyi baştan başlat.",
        "PAIR_REPLAY" => "Bu mesaj daha önce işlendi veya bu eşleştirmeye ait değil.",
        "PAIR_SIGNATURE" | "PAIR_KEY" | "PAIR_NO_KEY" => {
            "Mesaj doğrulanamadı; bozuk veya başka bir eşleştirmeye ait."
        }
        "PAIR_KEY_CONFLICT" => "Bu anahtar dönemi için farklı bir anahtar zaten kayıtlı.",
        "PAIR_NOT_ACTIVE" | "CONTROL_DEVICE_NOT_ACTIVE" => "Cihaz grupta etkin değil.",
        "WAIT_CONTROL" => {
            "Kontrol zinciri bu cihaza henüz gelmedi; `kapi serve` çalışırken klasör eşitlenince tekrar dene."
        }
        "PAIR_LIMIT" => "Mesaj veya zincir boyut sınırını aşıyor.",
        "PAIR_UPGRADE_REQUIRED" => {
            "Karşı cihaz eski sürüm (kuantum sonrası dayanıklı kapsül yok): iki tarafta da kapi'yi güncelle."
        }
        _ => "Eşleştirme tamamlanamadı.",
    }
}

fn store_error(error: StoreError) -> CliError {
    match error {
        StoreError::Value(code) if code.starts_with("PAIR_") || code.starts_with("WAIT_") => {
            CliError::new(pair_message(&code))
        }
        StoreError::Value(code) if code.starts_with("LEAVE_") => {
            CliError::new(leave_message(&code))
        }
        StoreError::Outbox(o) => CliError(format!("{}.", o.message())),
        StoreError::Unlock => CliError::new("Kurtarma anahtarı yanlış."),
        _ => CliError::new(crate::GENERIC),
    }
}

/// A pairing message: from `--input FILE`, else one line from the hidden prompt.
fn message(
    input: Option<&Path>,
    env: &mut Env,
    label: &str,
) -> Result<Zeroizing<String>, CliError> {
    let text = match input {
        Some(path) => {
            let mut data = Zeroizing::new(
                std::fs::read(path)
                    .map_err(|_| CliError::new("Mesaj dosyası okunamadı."))
                    .and_then(|d| {
                        (d.len() <= 512 * 1024)
                            .then_some(d)
                            .ok_or_else(|| CliError::new("Mesaj dosyası çok büyük."))
                    })?,
            );
            Zeroizing::new(
                String::from_utf8(std::mem::take(&mut *data))
                    .map_err(|_| CliError::new("Mesaj dosyası okunamadı."))?,
            )
        }
        None => prompt_secret(env, label),
    };
    let trimmed = Zeroizing::new(text.trim().to_owned());
    if trimmed.is_empty() {
        return Err(CliError::new("Mesaj boş."));
    }
    Ok(trimmed)
}

/// Create (user ran the command) and pin the sync folder; the stored path is absolute.
fn prepare_folder(dir: &Path) -> Result<String, CliError> {
    use std::os::unix::fs::DirBuilderExt;
    let bad = || CliError::new("Senkron klasörü oluşturulamadı veya okunamadı.");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|_| bad())?;
    let path = dir.canonicalize().map_err(|_| bad())?;
    if !path.is_dir() {
        return Err(bad());
    }
    path.to_str().map(str::to_owned).ok_or_else(bad)
}

pub(crate) fn run(action: SyncAction, data_dir: &Path, env: &mut Env) -> Outcome {
    let opened = open(data_dir, env)?;
    let now = Utc::now();
    match action {
        SyncAction::Status => status(&opened, env),
        SyncAction::Enable(folder) => enable(&folder, &opened, env, now),
        SyncAction::Invite => invite(&opened, env, now),
        SyncAction::Join(folder, name, input) => join(
            &folder,
            name.as_deref(),
            input.as_deref(),
            &opened,
            env,
            now,
        ),
        SyncAction::Approve(input) => approve(input.as_deref(), &opened, env, now),
        SyncAction::Reject => reject(&opened, env, now),
        SyncAction::JoinConfirm(input) => join_confirm(input.as_deref(), &opened, env, now),
        SyncAction::Finalize(input) => finalize(input.as_deref(), &opened, env, now),
        SyncAction::JoinFinish(input) => join_finish(input.as_deref(), &opened, env, now),
        SyncAction::Revoke(target) => revoke(&target, &opened, env, now),
        SyncAction::Capsule(target) => capsule(&target, &opened, env, now),
        SyncAction::CapsuleInstall(input) => capsule_install(input.as_deref(), &opened, env, now),
        SyncAction::PushTarget(url, server_device) => {
            push_target(&url, server_device.as_deref(), &opened, env)
        }
        SyncAction::PushClear => push_clear(&opened, env),
        SyncAction::MigrateToServer(url, server_device, apply) => migrate_to_server(
            url.as_deref(),
            server_device.as_deref(),
            apply,
            &opened,
            env,
            now,
        ),
        SyncAction::Leave(handoffs, releases, force) => {
            leave(&handoffs, &releases, force, &opened, env, now)
        }
        SyncAction::LeaveApprove(target) => leave_approve(&target, &opened, env, now),
        SyncAction::HistoryGrant => history_grant(&opened, env, now),
        SyncAction::Disable => disable(&opened, env),
    }
}

pub(crate) fn leave_message(code: &str) -> &'static str {
    match code {
        "LEAVE_OWNER" => "Grup sahibi cihaz ayrılamaz (grubu dağıtmak ayrı bir iştir).",
        "LEAVE_ACTIVE" => "Bu cihaz zaten ayrılıyor; durumu `kapi sync status` ile gör.",
        "LEAVE_BASELINE" => {
            "Geçmişin dışa aktarımı (baseline) sürüyor; bitince tekrar dene (`kapi serve` çalışmalı)."
        }
        "LEAVE_HANDOFF_PENDING" => {
            "Yarım kalmış bir kaynak devri var; owner onaylayıp hedef cihaz alana kadar ayrılınamaz."
        }
        "LEAVE_SOURCE_PLAN" => {
            "Bu cihazda toplanan her kaynak için tam olarak bir karar ver: --handoff KAYNAK=CİHAZ veya --release KAYNAK (bilinmeyen ya da yinelenen kaynak olamaz)."
        }
        "LEAVE_TARGET" => "Devir hedefi grupta etkin, bu cihazdan başka bir cihaz olmalı.",
        "LEAVE_NOT_REQUESTED" => {
            "Bu cihaz ayrılma duyurmadı ve onay bekleyen bir devri de yok."
        }
        _ => "Ayrılma işlemi tamamlanamadı.",
    }
}

fn clock_text(seconds: i64) -> String {
    Utc::from_unix_seconds(seconds).map_or_else(|| "bilinmiyor".to_owned(), |t| t.isoformat())
}

fn status(opened: &Opened, env: &mut Env) -> Outcome {
    let Some(s) = opened
        .db
        .read(sync_state::status)
        .map_err(|_| CliError::new(crate::GENERIC))?
    else {
        said(env, "Senkron: kapalı (bu kasada senkron grubu yok).");
        if opened.db.read(leave::has_left).unwrap_or(false) {
            said(
                env,
                "Bu kasa bir gruptan ayrıldı; veri yerinde duruyor. Yeniden katılmak için davetle `kapi sync join` (yeni cihaz kimliği alır).",
            );
        }
        return Ok(());
    };
    said(
        env,
        &format!(
            "Senkron: açık. Bu cihazda çalışıcı: {}.",
            if s.worker_on {
                "etkin"
            } else {
                "durduruldu (`kapi sync enable` ile sürdür)"
            }
        ),
    );
    said(
        env,
        &format!("Klasör: {}", s.folder.as_deref().unwrap_or("ayarlanmadı")),
    );
    if let Ok(Some(target)) = opened.db.read(sync_state::push_target) {
        said(
            env,
            &format!(
                "HTTPS hedefi: {} (sunucu cihaz {}); paketler klasör yerine buraya gider.",
                target.url, target.server_device_id
            ),
        );
    }
    said(
        env,
        &format!("Grup parmak izi: {}", grouped(&s.fingerprint)),
    );
    said(
        env,
        &format!(
            "Bu cihaz: {} ({}).",
            s.device_id,
            if s.owner { "owner" } else { "üye" }
        ),
    );
    said(
        env,
        &format!(
            "Kontrol revizyonu: {}; anahtar dönemi: {}.",
            s.control_revision, s.key_epoch
        ),
    );
    said(env, "Cihazlar:");
    for d in &s.devices {
        let me = if d.is_self { " (bu cihaz)" } else { "" };
        let name = d.name.as_deref().unwrap_or("?");
        said(
            env,
            &format!(
                "  {} \"{}\" [{}, {}]{me}",
                d.device_id, name, d.role, d.status
            ),
        );
    }
    said(
        env,
        &format!(
            "Kendi zincirin: kuyruğa girilen son seq {}, mühürlenen {}, yayımlanan {}.",
            s.head, s.sealed_through, s.published_through
        ),
    );
    said(
        env,
        &format!(
            "Kuyruk derinliği: {} kayıt, {} bayt{}.",
            s.queue_records,
            s.queue_bytes,
            if s.privacy_blocked {
                " (mahremiyet işlemi nedeniyle ihraç durdu)"
            } else {
                ""
            }
        ),
    );
    match s.worker.as_ref().and_then(|w| w.get("scan_at")?.as_i64()) {
        Some(at) => said(env, &format!("Son tarama: {} (UTC).", clock_text(at))),
        None => said(env, "Son tarama: henüz yok (`kapi serve` çalışmalı)."),
    }
    if let Some(w) = &s.worker {
        let applied = w.get("applied_total").and_then(|v| v.as_u64()).unwrap_or(0);
        said(env, &format!("Bu oturumda uygulanan paket: {applied}."));
        if let Some(code) = w.get("error").and_then(|v| v.as_str()) {
            said(env, &format!("Son hata kodu: {code}"));
        }
    }
    if s.waits.is_empty() {
        said(env, "Bekleyen paket: yok.");
    } else {
        let list: Vec<String> = s.waits.iter().map(|(k, n)| format!("{k}={n}")).collect();
        said(env, &format!("Bekleyen paketler: {}.", list.join(", ")));
    }
    for (author, code) in &s.halted {
        said(env, &format!("Durdurulmuş yazar: {author} ({code})."));
    }
    if let Some(revision) = s.fork_revision {
        said(
            env,
            &format!(
                "UYARI: kontrol zincirinde çatallanma (revizyon {revision}); yeni veri uygulanmaz."
            ),
        );
    }
    for (source, phase) in &s.baseline {
        said(env, &format!("Baseline sürüyor: {source} ({phase})."));
    }
    if let Some(line) = backfill_line(s.history.as_ref()) {
        said(env, &line);
    }
    leave_status_lines(opened, env);
    Ok(())
}

/// K14: the pre-join cloud history of this device (`None`: no grant, nothing to say).
fn backfill_line(h: Option<&kapi_store::sync_history::Status>) -> Option<String> {
    let h = h?;
    let skipped = if h.skipped > 0 {
        format!(", {} atlandı", h.skipped)
    } else {
        String::new()
    };
    Some(match h.state {
        "done" => format!(
            "Katılım öncesi bulut kayıtları: gruba gönderildi ({} kayıt{skipped}).",
            h.sent
        ),
        _ => format!(
            "Katılım öncesi bulut kayıtları gruba gönderiliyor: {} gönderildi, {} sırada{skipped} (`kapi serve` çalışmalı).",
            h.sent, h.pending
        ),
    })
}

/// The leave part of `kapi sync status` (K6b): this device's own leave, and (owner) the members
/// that announced one or wait for a handoff grant.
fn leave_status_lines(opened: &Opened, env: &mut Env) {
    if let Ok(Some(own)) = opened.db.read(leave::status) {
        said(env, &leave_state_text(&own));
    }
    for r in opened.db.read(leave::requests).unwrap_or_default() {
        let name = r.name.as_deref().unwrap_or("?");
        let state = match r.left_seq {
            Some(_) => "ayrıldığını duyurdu".to_owned(),
            None => "kaynak devri bekliyor".to_owned(),
        };
        said(
            env,
            &format!("Ayrılma isteği: {} \"{name}\" {state}.", r.device_id),
        );
        for h in &r.pending_handoffs {
            said(
                env,
                &format!(
                    "  devir: {} -> {}{}",
                    h.source,
                    h.to_device_id,
                    if h.grantable { "" } else { " (onaylanamaz)" }
                ),
            );
        }
        said(
            env,
            &format!(
                "  Owner cihazda `kapi serve` çalışıyorsa otomatik tamamlanır; takılırsa kurtarma: `kapi sync leave-approve {}`.",
                r.device_id
            ),
        );
    }
    if let Ok(Some(log)) = opened.db.read(leave::auto_log) {
        let events = log
            .get("events")
            .and_then(|v| v.as_array())
            .map_or(&[][..], Vec::as_slice);
        for e in &events[events.len().saturating_sub(3)..] {
            let who = e
                .get("name")
                .and_then(|v| v.as_str())
                .or_else(|| e.get("device_id").and_then(|v| v.as_str()))
                .unwrap_or("?");
            if let Some(r) = e.get("revoked").filter(|r| !r.is_null()) {
                said(
                    env,
                    &format!(
                        "\"{who}\" gruptan ayrıldı (otomatik); yeni anahtar dönemi {}. Kalan cihazlara kapsül gerekir: `kapi sync capsule KİMLİK`.",
                        r.get("epoch").and_then(|v| v.as_u64()).unwrap_or(0)
                    ),
                );
            } else {
                said(
                    env,
                    &format!("\"{who}\" için kaynak devirleri otomatik onaylandı."),
                );
            }
        }
        if let Some(code) = log
            .get("error")
            .and_then(|e| e.get("code"))
            .and_then(|v| v.as_str())
        {
            said(
                env,
                &format!(
                    "Otomatik ayrılma onayı başarısız ({code}); `kapi serve` sonraki turda yeniden dener. Elle: `kapi sync leave-approve CİHAZ`."
                ),
            );
        }
    }
}

fn leave_state_text(s: &leave::LeaveStatus) -> String {
    match (s.state, s.seq) {
        ("announced", Some(seq)) => format!(
            "Gruptan ayrılma: duyuru kaydı (seq {seq}) kuyrukta; yayımlanınca bu cihaz grubu unutacak (`kapi serve` çalışmalı)."
        ),
        _ => format!(
            "Gruptan ayrılma sürüyor: {} kayıt gönderilip diğer cihazlarca onaylanmayı bekliyor{}{}. Sonra duyuru kaydı gider (`kapi serve` çalışmalı; beklemeden duyurmak için `kapi sync leave --force`).",
            s.queue_records,
            if s.baseline_pending { ", geçmiş dışa aktarımı sürüyor" } else { "" },
            if s.force { " (--force)" } else { "" },
        ),
    }
}

fn enable(folder: &Path, opened: &Opened, env: &mut Env, now: Utc) -> Outcome {
    let gate = opened
        .db
        .read(sync_state::gate)
        .map_err(|_| CliError::new(crate::GENERIC))?;
    if gate.enabled {
        if gate.worker_on && gate.folder.is_some() {
            return Err(CliError::new("Senkron bu kasada zaten açık."));
        }
        // A group exists: this is only "resume" (after `disable`) or a missing folder.
        let path = prepare_folder(folder)?;
        opened
            .db
            .transaction(|c| {
                sync_state::set_folder(c, &path)?;
                sync_state::set_worker_enabled(c, true)
            })
            .map_err(store_error)?;
        said(env, "Senkron bu cihazda sürdürüldü; klasör ayarlandı.");
        return Ok(());
    }
    // The owner root seed is wrapped with the recovery key: prove it before anything else.
    let recovery = prompt_secret(env, "Kurtarma anahtarı: ");
    let key = opened
        .vault
        .verified_recovery_key(recovery.trim())
        .map_err(|_| CliError::new("Kurtarma anahtarı yanlış."))?;
    let path = prepare_folder(folder)?;
    let genesis = opened
        .db
        .transaction(|c| {
            let genesis = control::create_group_in(c, &key, control::Role::Desktop, now)?;
            sync_state::set_folder(c, &path)?;
            sync_state::set_worker_enabled(c, true)?;
            sync_state::start_baselines(c, now)?;
            Ok(genesis)
        })
        .map_err(store_error)?;
    said(env, "Senkron açıldı; bu cihaz grubun owner'ı.");
    said(env, &format!("Klasör: {path}"));
    said(
        env,
        &format!("Grup parmak izi: {}", grouped(&genesis.fingerprint)),
    );
    said(
        env,
        "Mevcut geçmiş `kapi serve` çalışırken parça parça kuyruğa alınır (bu sürede kaynak toplayıcılar duraklar).",
    );
    said(
        env,
        "İkinci cihaz eklemek için `kapi sync invite` çalıştır.",
    );
    Ok(())
}

fn invite(opened: &Opened, env: &mut Env, now: Utc) -> Outcome {
    require_on(opened)?;
    let invite = pairing::owner_create_invite(&opened.db, now).map_err(store_error)?;
    said(
        env,
        "Davet (10 dakika geçerli, tek kullanımlık; gizli kod içerir, yalnız yeni cihaza ver):",
    );
    said(env, &invite.text);
    said(
        env,
        "Owner parmak izi (yeni cihaz bunu yazmanı isteyecek; başka kanaldan söyle):",
    );
    said(env, &grouped(&invite.owner_fingerprint));
    Ok(())
}

fn require_on(opened: &Opened) -> Outcome {
    let on = opened
        .db
        .read(kapi_store::sync_outbox::is_enabled)
        .map_err(|_| CliError::new(crate::GENERIC))?;
    if on {
        Ok(())
    } else {
        Err(CliError::new(SYNC_OFF))
    }
}

fn join(
    folder: &Path,
    name: Option<&str>,
    input: Option<&Path>,
    opened: &Opened,
    env: &mut Env,
    now: Utc,
) -> Outcome {
    let invite = message(input, env, "Davet: ")?;
    let typed = (env.line)("Owner cihazın gösterdiği owner parmak izi: ");
    let name = match name {
        Some(name) => name.to_owned(),
        None => opened
            .db
            .read(|c| {
                let id = kapi_store::device::device_id_in(c)?;
                kapi_store::device::device_name_in(c, &id)
            })
            .unwrap_or_else(|_| "Yeni cihaz".to_owned()),
    };
    let started =
        pairing::join_begin(&opened.db, &invite, &typed, &name, now).map_err(store_error)?;
    let path = prepare_folder(folder)?;
    opened
        .db
        .transaction(|c| sync_state::set_folder(c, &path))
        .map_err(store_error)?;
    said(
        env,
        "İstek (owner cihazda `kapi sync approve` ile yapıştır):",
    );
    said(env, &started.request);
    said(
        env,
        "Bu cihazın parmak izi (owner cihaz bunu gösterecek; ikisini karşılaştır):",
    );
    said(
        env,
        &format!("  imza: {}", grouped(&started.sign_fingerprint)),
    );
    said(
        env,
        &format!("  anahtar anlaşması: {}", grouped(&started.kx_fingerprint)),
    );
    Ok(())
}

fn approve(input: Option<&Path>, opened: &Opened, env: &mut Env, now: Utc) -> Outcome {
    require_on(opened)?;
    let request = message(input, env, "İstek: ")?;
    let info = pairing::owner_open_request(&opened.db, &request, now).map_err(store_error)?;
    said(env, "Yeni cihaz eşleşmek istiyor:");
    said(env, &format!("  ad: {}", info.device_name));
    said(env, &format!("  kimlik: {}", info.device_id));
    said(
        env,
        &format!("  imza parmak izi: {}", grouped(&info.sign_fingerprint)),
    );
    said(
        env,
        &format!(
            "  anahtar anlaşması parmak izi: {}",
            grouped(&info.kx_fingerprint)
        ),
    );
    said(
        env,
        "Bu değerler yeni cihazın ekranındakiyle birebir aynı mı? Aynıysa imza parmak izini oradan oku ve yaz; vazgeçmek için boş bırak.",
    );
    let typed = (env.line)("Yeni cihazın ekranındaki imza parmak izi: ");
    if typed.trim().is_empty() {
        return Err(CliError::new(
            "Onay verilmedi. Reddetmek için `kapi sync reject` çalıştır.",
        ));
    }
    let offer = pairing::owner_approve(&opened.db, &info.pair_id, &typed, true, now)
        .map_err(store_error)?;
    said(
        env,
        "Teklif (yeni cihazda `kapi sync join-confirm` ile yapıştır):",
    );
    said(env, &offer);
    Ok(())
}

fn reject(opened: &Opened, env: &mut Env, now: Utc) -> Outcome {
    require_on(opened)?;
    let live = opened
        .db
        .read(|c| pairing::owner_live_pair(c, now))
        .map_err(store_error)?;
    let Some((pair_id, _)) = live else {
        return Err(CliError::new("Reddedilecek açık bir davet yok."));
    };
    pairing::owner_reject(&opened.db, &pair_id, now).map_err(store_error)?;
    said(
        env,
        "Eşleştirme reddedildi; bu davetle hiçbir cihaz eklenemez.",
    );
    Ok(())
}

fn join_confirm(input: Option<&Path>, opened: &Opened, env: &mut Env, now: Utc) -> Outcome {
    let offer = message(input, env, "Teklif: ")?;
    let confirm = pairing::join_confirm(&opened.db, &offer, now).map_err(store_error)?;
    said(
        env,
        "Doğrulama (owner cihazda `kapi sync finalize` ile yapıştır):",
    );
    said(env, &confirm);
    Ok(())
}

fn finalize(input: Option<&Path>, opened: &Opened, env: &mut Env, now: Utc) -> Outcome {
    require_on(opened)?;
    let confirm = message(input, env, "Doğrulama: ")?;
    let done = pairing::owner_finalize(&opened.db, &confirm, now).map_err(store_error)?;
    said(
        env,
        &format!(
            "Cihaz gruba eklendi: {} (kontrol revizyonu {}).",
            done.device_id, done.revision
        ),
    );
    said(
        env,
        "Tamamlama (yeni cihazda `kapi sync join-finish` ile yapıştır):",
    );
    said(env, &done.complete);
    said(
        env,
        "Yeni kontrol revizyonu klasöre `kapi serve` çalışırken yayımlanır.",
    );
    Ok(())
}

fn join_finish(input: Option<&Path>, opened: &Opened, env: &mut Env, now: Utc) -> Outcome {
    let complete = message(input, env, "Tamamlama: ")?;
    let joined = pairing::join_finish(&opened.db, &complete, now).map_err(store_error)?;
    // This device must not collect what the group gave to the owner (5.8c item 7).
    let changed = opened
        .db
        .transaction(sync_state::reconcile_source_owners)
        .map_err(store_error)?;
    said(
        env,
        &format!(
            "Senkron grubuna katıldın (kontrol revizyonu {}, anahtar dönemi {}).",
            joined.head_revision, joined.key_epoch
        ),
    );
    if !changed.is_empty() {
        said(
            env,
            &format!(
                "Bu cihazda toplanmayacak kaynaklar owner'a bırakıldı: {}.",
                changed.join(", ")
            ),
        );
    }
    said(
        env,
        "Veri `kapi serve` çalışırken klasör üzerinden akmaya başlar.",
    );
    Ok(())
}

fn revoke(target: &str, opened: &Opened, env: &mut Env, now: Utc) -> Outcome {
    require_on(opened)?;
    let (revocation, capsules) = pairing::owner_revoke_with_capsules(&opened.db, target, now)
        .map_err(|error| match error {
            StoreError::Value(_) => {
                CliError::new("Cihaz iptal edilemedi: kimlik bilinmiyor, owner'ın kendisi veya zaten iptal edilmiş.")
            }
            other => store_error(other),
        })?;
    said(
        env,
        &format!(
            "Cihaz iptal edildi: {} (kontrol revizyonu {}, yeni anahtar dönemi {}).",
            revocation.revoked_device_id, revocation.revision, revocation.new_epoch
        ),
    );
    said(
        env,
        "Yeni anahtar klasöre konmaz. Kalan her cihazda `kapi sync capsule-install` ile ilgili kapsülü yapıştır (10 dakika geçerli; süresi dolarsa `kapi sync capsule KİMLİK` ile yenisini al):",
    );
    for (id, text) in capsules {
        said(env, &format!("Kapsül, cihaz {id}:"));
        said(env, &text);
    }
    Ok(())
}

/// K14, owner only: the one-time permission to publish pre-join cloud history for every active
/// desktop that has none (devices that joined before K14; new joins get it when they are
/// admitted). One control revision; the devices' `kapi serve` do the rest.
fn history_grant(opened: &Opened, env: &mut Env, now: Utc) -> Outcome {
    require_on(opened)?;
    let granted = opened
        .db
        .transaction(|c| control::owner_grant_missing_history(c, now))
        .map_err(|error| match error {
            StoreError::Value(_) => CliError::new("Bu komut yalnız grup sahibi cihazda çalışır."),
            other => store_error(other),
        })?;
    if granted == 0 {
        said(
            env,
            "Katılım öncesi bulut kayıtları için izin bekleyen cihaz yok.",
        );
    } else {
        said(
            env,
            &format!(
                "{granted} cihaza katılım öncesi bulut kayıtlarını gruba gönderme izni verildi (tek revizyon). Eski sürümlü cihazlar bu revizyonda durur: önce hepsini yükselt. `kapi serve` çalışmalı; ilerleme: `kapi sync status`."
            ),
        );
    }
    Ok(())
}

fn capsule(target: &str, opened: &Opened, env: &mut Env, now: Utc) -> Outcome {
    require_on(opened)?;
    let text =
        pairing::owner_current_capsule(&opened.db, target, now).map_err(|error| match error {
            StoreError::Value(_) => {
                CliError::new("Kapsül üretilemedi: owner değilsin veya cihaz etkin değil.")
            }
            other => store_error(other),
        })?;
    said(env, &format!("Kapsül, cihaz {target}:"));
    said(env, &text);
    Ok(())
}

fn capsule_install(input: Option<&Path>, opened: &Opened, env: &mut Env, now: Utc) -> Outcome {
    require_on(opened)?;
    let text = message(input, env, "Kapsül: ")?;
    let done = pairing::install_epoch_capsule(&opened.db, &text, now).map_err(store_error)?;
    said(
        env,
        &if done.installed {
            format!("Anahtar dönemi {} kuruldu.", done.epoch)
        } else {
            format!("Anahtar dönemi {} zaten kuruluydu.", done.epoch)
        },
    );
    Ok(())
}

/// `kapi sync push-target URL [--server-device ID]` (6.4): send packets to a kapi server over
/// HTTPS instead of the folder. The server is a group member (paired like any device); its id is
/// pinned here and its signed receipts are the only acknowledgement that frees the outbox.
fn push_target(url: &str, server_device: Option<&str>, opened: &Opened, env: &mut Env) -> Outcome {
    require_on(opened)?;
    if crate::sync_push::validate_target(url, true).is_none() {
        return Err(CliError::new(
            "Hedef adres geçersiz: `https://sunucu.ornek.org` biçiminde olmalı (yalnız geri döngü adresinde `http://`); kullanıcı bilgisi, sorgu ve parça içermemeli.",
        ));
    }
    let status = opened
        .db
        .read(sync_state::status)
        .map_err(|_| CliError::new(crate::GENERIC))?
        .ok_or_else(|| CliError::new(SYNC_OFF))?;
    let candidates: Vec<&str> = status
        .devices
        .iter()
        .filter(|d| !d.is_self && d.status == "active")
        .filter(|d| match server_device {
            Some(id) => d.device_id == id,
            None => d.role == "server",
        })
        .map(|d| d.device_id.as_str())
        .collect();
    let [server] = candidates.as_slice() else {
        return Err(CliError::new(if server_device.is_some() {
            "Bu kimlikte etkin bir cihaz grupta yok; `kapi sync status` ile cihazları kontrol et."
        } else {
            "Grupta tam olarak bir etkin sunucu cihazı bulunamadı; `--server-device CİHAZ_KİMLİĞİ` ver (sunucu önce `kapi sync join` ile gruba eklenmiş olmalı)."
        }));
    };
    let target = sync_state::PushTarget {
        url: url.to_owned(),
        server_device_id: (*server).to_owned(),
    };
    opened
        .db
        .transaction(|c| sync_state::set_push_target(c, &target))
        .map_err(store_error)?;
    said(
        env,
        &format!("HTTPS hedefi ayarlandı; sunucu cihaz: {server}."),
    );
    said(
        env,
        "`kapi serve` çalışırken paketler klasör yerine buraya gönderilir; kuyruk yalnız sunucunun imzalı makbuzundan sonra boşalır. Klasör bu cihazda kullanılmaz.",
    );
    said(env, "Geri dönmek için `kapi sync push-clear`.");
    Ok(())
}

/// `kapi sync migrate-to-server [URL] [--server-device ID] [--apply]` (6.7, C -> B).
/// Dry-run by default: shows the history position and which cloud sources would move.
/// `--apply` sets the HTTPS target (when a URL is given), then hands the cloud sources to the
/// server once the history is fully acknowledged; run it again until it says "tamam".
fn migrate_to_server(
    url: Option<&str>,
    server_device: Option<&str>,
    apply: bool,
    opened: &Opened,
    env: &mut Env,
    now: Utc,
) -> Outcome {
    use kapi_store::sync_migration::{self as migration, Move};
    require_on(opened)?;
    let mut failed: Vec<(String, &'static str)> = Vec::new();
    if apply {
        if let Some(url) = url {
            if crate::sync_push::validate_target(url, true).is_none() {
                return Err(CliError::new(
                    "Hedef adres geçersiz: `https://sunucu.ornek.org` biçiminde olmalı.",
                ));
            }
            let server = opened
                .db
                .read(|c| migration::server_device(c, server_device))
                .map_err(store_error)?
                .map_err(CliError::new)?;
            let target = sync_state::PushTarget {
                url: url.to_owned(),
                server_device_id: server,
            };
            opened
                .db
                .transaction(|c| sync_state::set_push_target(c, &target))
                .map_err(store_error)?;
            said(env, "HTTPS hedefi ayarlandı.");
        }
        let done = migration::apply(&opened.db, server_device, now).map_err(store_error)?;
        report_applied(&done, env);
        failed = done.failed;
        if let Some(reason) = done.waiting {
            said(env, &format!("Bekliyor: {reason}."));
            said(
                env,
                "`kapi serve` çalışırken geçmiş sunucuya yüklenir; sonra bu komutu `--apply` ile yeniden çalıştır.",
            );
        }
    }
    let plan = opened
        .db
        .read(|c| migration::plan(c, server_device))
        .map_err(store_error)?
        .ok_or_else(|| CliError::new(SYNC_OFF))?;
    said(env, "C -> B geçişi:");
    said(
        env,
        &format!(
            "  Sunucu cihaz: {}",
            plan.server_device
                .as_deref()
                .or(plan.problem)
                .unwrap_or("bilinmiyor")
        ),
    );
    said(
        env,
        &format!(
            "  HTTPS hedefi: {}",
            plan.push_target.as_ref().map_or("yok", |t| t.url.as_str())
        ),
    );
    said(
        env,
        &format!(
            "  Geçmiş: {} / {} kayıt sunucuda onaylandı; kuyrukta {}; bitmemiş baseline {}; {}",
            plan.acked_through,
            plan.head,
            plan.queue_records,
            plan.baseline.len(),
            if plan.history_ready {
                "tamam"
            } else {
                "bitmedi"
            }
        ),
    );
    if !plan.group_owner {
        said(
            env,
            "  Bu cihaz grup sahibi değil: devri yalnız grup sahibi cihaz imzalayabilir.",
        );
    }
    for line in &plan.sources {
        let text = match &line.state {
            Move::Movable if apply => "bu cihazda (devir bekliyor)".to_owned(),
            Move::Movable => "sunucuya devredilecek".to_owned(),
            Move::Done => "sunucuda".to_owned(),
            Move::OtherDevice(id) => format!("{id} cihazında: o cihaz çalıştırmalı"),
            Move::InFlight => "devir yolda (sunucu henüz almadı)".to_owned(),
            Move::NoGrant => "senkron kaydı yok".to_owned(),
        };
        said(env, &format!("  {}: {text}", line.source));
    }
    if !apply {
        said(
            env,
            "Bu bir deneme: hiçbir şey değişmedi. Uygulamak için `--apply` ekle (ilk seferde sunucu adresiyle).",
        );
    } else if plan.sources.iter().any(|l| l.state == Move::Done) {
        said(
            env,
            "Kimlik bilgileri taşınmaz: sunucuda her kaynak panelde \"yeniden bağlan\" gösterir; hesabı orada gir. ActivityWatch ve Super Productivity masaüstünde kalır.",
        );
    }
    failed_outcome(&failed)
}

/// Per-source summary of `--apply`: moved / already on the server / failed (with a short code).
fn report_applied(done: &kapi_store::sync_migration::Applied, env: &mut Env) {
    for source in &done.moved {
        said(env, &format!("Devredildi: {source}"));
    }
    for source in &done.already {
        said(env, &format!("Zaten devredilmiş: {source}"));
    }
    for (source, code) in &done.failed {
        said(
            env,
            &format!("Hata: {source} ({code}); atlandı, tekrar denenebilir"),
        );
    }
}

/// A non-zero exit when at least one source failed, so scripts notice.
fn failed_outcome(failed: &[(String, &'static str)]) -> Outcome {
    if failed.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = failed.iter().map(|(s, _)| s.as_str()).collect();
    Err(CliError(format!(
        "{} kaynak devredilemedi: {}. Diğerleri işlendi; komutu yeniden çalıştırınca yalnız bunlar denenir.",
        failed.len(),
        names.join(", ")
    )))
}

fn push_clear(opened: &Opened, env: &mut Env) -> Outcome {
    require_on(opened)?;
    opened
        .db
        .transaction(sync_state::clear_push_target)
        .map_err(store_error)?;
    said(
        env,
        "HTTPS hedefi kaldırıldı; ayarlıysa klasör taşıyıcısı sürer. Kuyruk ve paketler korunur.",
    );
    Ok(())
}

/// `kapi sync leave [--handoff KAYNAK=CİHAZ]... [--release KAYNAK]... [--force]` (K6b). The
/// device hands each source it collects to a named member or gives it up, stops exporting new
/// data and announces its departure once everything queued reached the other devices. The owner
/// finishes it: `kapi serve` on the owner does so automatically (grants the handoffs, then revokes the
/// device); `kapi sync leave-approve` is the manual recovery path.
/// Running it again while a leave is in progress only shows (and advances) the state.
fn leave(
    handoffs: &[(String, String)],
    releases: &[String],
    force: bool,
    opened: &Opened,
    env: &mut Env,
    now: Utc,
) -> Outcome {
    require_on(opened)?;
    let own = opened
        .db
        .read(leave::status)
        .map_err(|_| CliError::new(crate::GENERIC))?;
    if own.is_some() {
        let progress = if force && handoffs.is_empty() && releases.is_empty() {
            // Already leaving: `--force` stops waiting for the other devices' receipts.
            leave::force_now(&opened.db, now).map_err(store_error)?
        } else {
            leave::advance(&opened.db, now).map_err(store_error)?
        };
        match progress {
            leave::Progress::Left => {
                said(env, "Gruptan ayrıldın: bu cihaz grubu unuttu.");
                said(
                    env,
                    "Verin bu kasada duruyor (kendi topladıkların ve gruptan gelenler). Owner cihazda `kapi serve` çalışıyorsa seni gruptan çıkarma otomatik tamamlanır; sonra davetle yeniden katılabilirsin (yeni cihaz kimliğiyle).",
                );
            }
            _ => {
                if let Some(own) = opened
                    .db
                    .read(leave::status)
                    .map_err(|_| CliError::new(crate::GENERIC))?
                {
                    said(env, &leave_state_text(&own));
                }
            }
        }
        return Ok(());
    }
    let options = opened
        .db
        .read(leave::options)
        .map_err(store_error)?
        .ok_or_else(|| CliError::new(SYNC_OFF))?;
    if let Some(blocker) = options.blocker {
        return Err(CliError::new(leave_message(blocker)));
    }
    let mut plan = leave::LeavePlan {
        force,
        ..leave::LeavePlan::default()
    };
    for (source, device) in handoffs {
        plan.handoffs.insert(source.clone(), device.clone());
    }
    plan.released.extend(releases.iter().cloned());
    for source in &options.sources {
        let how = match (plan.handoffs.get(source), plan.released.contains(source)) {
            (Some(device), _) => format!("{device} cihazına devredilecek"),
            (None, true) => {
                "bırakılacak (owner devralır, bağlantıyı yeniden kurması gerekir)".to_owned()
            }
            (None, false) => "KARAR YOK (--handoff veya --release ver)".to_owned(),
        };
        said(env, &format!("  {source}: {how}"));
    }
    if options.sources.is_empty() {
        said(env, "Bu cihazda toplanan devredilebilir kaynak yok.");
    }
    said(
        env,
        "Ayrılınca: bu cihaz yeni veri göndermez ve almaz; sıradaki kayıtlar diğer cihazlara gittikten sonra grubu unutur, sırları ve anahtarları siler, verini tutar. Geri alınamaz.",
    );
    let typed = (env.line)("Gruptan ayrılmak için `ayrıl` yaz: ");
    if !matches!(typed.trim().to_lowercase().as_str(), "ayrıl" | "ayril") {
        return Err(CliError::new("Onay verilmedi; hiçbir şey değişmedi."));
    }
    let started = leave::begin(&opened.db, &plan, now).map_err(store_error)?;
    for (source, to) in &started.handed_off {
        said(env, &format!("Devir kuyruğa alındı: {source} -> {to}"));
    }
    for source in &started.released {
        said(env, &format!("Bırakıldı: {source}"));
    }
    said(
        env,
        "Ayrılma başladı. `kapi serve` çalışırken kayıtların gönderilmesi beklenir; owner cihazda `kapi serve` çalışıyorsa devirler ve çıkarılma otomatik tamamlanır. Durum: `kapi sync status` veya bu komutu tekrar çalıştır.",
    );
    Ok(())
}

/// `kapi sync leave-approve CİHAZ` (owner; recovery path, `kapi serve` does the same on its own
/// every tick): grants the handoffs the member made and, once its
/// departure announcement arrived, revokes it (new key epoch, capsules for the others). Run it
/// again until it says the device was removed.
fn leave_approve(target: &str, opened: &Opened, env: &mut Env, now: Utc) -> Outcome {
    require_on(opened)?;
    // `kapi serve` may have finished it already (automatic approval): nothing is left to do.
    if opened
        .db
        .read(|c| leave::auto_revoked(c, target))
        .ok()
        .flatten()
        .is_some()
    {
        said(
            env,
            "Bu cihaz gruptan zaten otomatik çıkarıldı (kapi serve). Kalan cihazlara kapsül gerekirse: `kapi sync capsule KİMLİK`.",
        );
        return Ok(());
    }
    let approval = leave::approve(&opened.db, target, now).map_err(|error| match error {
        StoreError::Value(ref code) if code == "PAIR_NOT_OWNER" => {
            CliError::new("Bu cihaz senkron grubunun owner'ı değil.")
        }
        StoreError::Value(ref code) if code == "CONTROL_DEVICE_NOT_ACTIVE" => {
            CliError::new("Cihaz grupta etkin değil veya owner'ın kendisi.")
        }
        other => store_error(other),
    })?;
    for (source, to) in &approval.granted {
        said(env, &format!("Devir onaylandı: {source} -> {to}"));
    }
    let Some((revocation, capsules)) = approval.revoked else {
        said(
            env,
            "Ayrılma duyurusu henüz gelmedi (cihazın kayıtları devir onayını bekliyordu). `kapi serve` çalışırken akış sürer; duyuru gelince bu komutu tekrar çalıştır.",
        );
        return Ok(());
    };
    for source in &approval.taken_over {
        said(
            env,
            &format!("Kaynak sana düştü: {source} (hesabı bu cihazda yeniden bağlaman gerekir)."),
        );
    }
    said(
        env,
        &format!(
            "Cihaz gruptan çıkarıldı: {} (kontrol revizyonu {}, yeni anahtar dönemi {}).",
            revocation.revoked_device_id, revocation.revision, revocation.new_epoch
        ),
    );
    said(
        env,
        "Kalan her cihazda `kapi sync capsule-install` ile ilgili kapsülü yapıştır (10 dakika geçerli; süresi dolarsa `kapi sync capsule KİMLİK`):",
    );
    for (id, text) in capsules {
        said(env, &format!("Kapsül, cihaz {id}:"));
        said(env, &text);
    }
    Ok(())
}

fn disable(opened: &Opened, env: &mut Env) -> Outcome {
    require_on(opened)?;
    opened
        .db
        .transaction(|c| sync_state::set_worker_enabled(c, false))
        .map_err(store_error)?;
    said(env, "Senkron çalışıcısı bu cihazda durduruldu.");
    said(
        env,
        "Yapmaz: grubu, anahtarları, klasörü ve verini silmez; diğer cihazları ve onların verisini etkilemez; cihazı gruptan çıkarmaz.",
    );
    said(
        env,
        "Yapar: `kapi serve` bu cihazda klasöre yazmayı, klasörü okumayı ve baseline'ı bırakır. Kayıtlar kuyrukta birikmeye devam eder (sınır 100.000 kayıt); uzun süre kapalı kalacaksa kuyruk dolabilir.",
    );
    said(
        env,
        "Sürdürmek için `kapi sync enable --folder KLASÖR` çalıştır (kurtarma anahtarı gerekmez).",
    );
    Ok(())
}

#[cfg(test)]
mod migrate_summary_tests {
    use super::*;
    use kapi_store::sync_migration::Applied;

    #[test]
    fn summary_lists_every_state_and_failures_make_the_outcome_an_error() {
        let done = Applied {
            moved: vec!["lastfm".into()],
            already: vec!["trakt".into()],
            failed: vec![("steam".into(), "DATABASE")],
            waiting: None,
        };
        let buffer = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        struct Sink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl Write for Sink {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(data);
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut env = Env {
            prompt: Box::new(|_| String::new()),
            line: Box::new(|_| String::new()),
            kdf: kapi_store::KdfParams {
                opslimit: 1,
                memlimit: 8192,
            },
            out: Box::new(Sink(buffer.clone())),
            err: Box::new(std::io::sink()),
        };
        report_applied(&done, &mut env);
        let text = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
        assert!(text.contains("Devredildi: lastfm"), "{text}");
        assert!(text.contains("Zaten devredilmiş: trakt"), "{text}");
        assert!(text.contains("Hata: steam (DATABASE)"), "{text}");
        assert!(failed_outcome(&done.failed).is_err());
        assert!(failed_outcome(&[]).is_ok());
    }
}

#[cfg(test)]
mod backfill_line_tests {
    use super::*;
    use kapi_store::sync_history::Status;

    #[test]
    fn the_status_line_shows_progress_and_stays_silent_without_a_grant() {
        assert_eq!(backfill_line(None), None);
        let running = Status {
            state: "running",
            total: 100,
            pending: 40,
            sent: 58,
            skipped: 2,
        };
        let text = backfill_line(Some(&running)).unwrap();
        assert!(
            text.contains("58 gönderildi, 40 sırada, 2 atlandı"),
            "{text}"
        );
        let done = Status {
            state: "done",
            total: 100,
            pending: 0,
            sent: 100,
            skipped: 0,
        };
        assert_eq!(
            backfill_line(Some(&done)).unwrap(),
            "Katılım öncesi bulut kayıtları: gruba gönderildi (100 kayıt)."
        );
    }
}
