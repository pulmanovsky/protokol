//! Reports sent to the person's own server («Надіслати»)
//!
//! Nothing is sent until a connection code is pasted in Settings →
//! Конфіденційність. The code carries the server's address, this Mac's key
//! for putting reports there, and the server's public encryption key. Then the
//! report form gets «Надіслати», and, if the switch is on, a report about the
//! work goes once a week by itself.
//!
//! What goes out is the report zip encrypted on this Mac (age, X25519) to the
//! server's key: whoever sits between, or gets into the receiving service,
//! sees only ciphertext. The server can only take the file: its answer is read
//! for its status alone, redirects are not followed, and nothing it says is
//! ever run or shown as an instruction.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, Runtime};

const FILE: &str = "report-delivery.json";
const CODE_PREFIX: &str = "prk1-";
/// The biggest report sent: the mailbox keeps at most 25 MiB of encrypted report
/// (server/report-mailbox/worker.js), and encryption adds a little
const MAX_BYTES: u64 = 24 * 1024 * 1024;
/// Pauses before the repeats of a request whose connection did not open
const RETRY_AFTER: [Duration; 2] = [Duration::from_secs(3), Duration::from_secs(10)];
/// How often a report about the work goes by itself, when switched on
const WEEK: chrono::Duration = chrono::Duration::days(7);
/// Reports kept on this Mac after sending, so what went out can be seen
const SENT_KEEP: usize = 10;
pub const SENT_DIR: &str = "надіслані звіти";

/// What the code gives, and what happened since
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
struct Delivery {
    url: String,
    key: String,
    /// age recipient «age1…»: the server's public key
    to: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    weekly: bool,
    #[serde(default)]
    last_sent: Option<String>,
    #[serde(default)]
    last_weekly: Option<String>,
    #[serde(default)]
    last_error: Option<String>,
}

/// The connection code as pasted: «prk1-» + base64url of {"u","k","r","n"}
#[derive(Debug, Deserialize)]
struct CodeBody {
    u: String,
    k: String,
    r: String,
    #[serde(default)]
    n: Option<String>,
}

/// Tailscale addresses (100.64.0.0/10) and this Mac itself may be spoken to
/// without TLS: the first are inside WireGuard already
fn plain_http_allowed(host: &str) -> bool {
    if host == "localhost" || host == "127.0.0.1" || host == "::1" || host == "[::1]" {
        return true;
    }
    match host.parse::<std::net::Ipv4Addr>() {
        Ok(ip) => {
            let o = ip.octets();
            o[0] == 100 && (64..128).contains(&o[1])
        }
        Err(_) => false,
    }
}

fn check_url(raw: &str) -> Result<String, String> {
    let url = url::Url::parse(raw.trim()).map_err(|_| "Адреса сервера в коді неправильна".to_string())?;
    let host = url.host_str().unwrap_or_default().to_string();
    let ok = match url.scheme() {
        "https" => !host.is_empty(),
        "http" => plain_http_allowed(&host),
        _ => false,
    };
    if !ok || !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return Err("Адреса сервера в коді неправильна: потрібна https-адреса без паролів і параметрів".into());
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

fn parse_code(code: &str) -> Result<Delivery, String> {
    use base64::Engine;
    let wrong = || "Код підключення неправильний. Скопіюйте його ще раз повністю".to_string();
    let body = code.trim().strip_prefix(CODE_PREFIX).ok_or_else(wrong)?;
    let body: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(body.trim_end_matches('=')).map_err(|_| wrong())?;
    let c: CodeBody = serde_json::from_slice(&bytes).map_err(|_| wrong())?;
    let url = check_url(&c.u)?;
    if c.k.len() < 32 || c.k.len() > 128 || !c.k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err(wrong());
    }
    c.r.parse::<age::x25519::Recipient>().map_err(|_| "Ключ шифрування в коді неправильний".to_string())?;
    let label = c.n.map(|n| n.chars().filter(|ch| !ch.is_control()).take(60).collect::<String>()).filter(|n| !n.trim().is_empty());
    Ok(Delivery { url, key: c.k, to: c.r, label, ..Default::default() })
}

fn path<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf, String> {
    Ok(app.path().app_data_dir().map_err(|e| e.to_string())?.join(FILE))
}

fn load_from(p: &Path) -> Option<Delivery> {
    fs::read_to_string(p).ok().and_then(|t| serde_json::from_str(&t).ok())
}

fn load<R: Runtime>(app: &AppHandle<R>) -> Option<Delivery> {
    load_from(&path(app).ok()?)
}

/// Written so only this user can read it: the key lets reports be put on the server
fn save_to(p: &Path, d: &Delivery) -> Result<(), String> {
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = p.with_extension("tmp");
    let text = serde_json::to_string_pretty(d).map_err(|e| e.to_string())?;
    {
        let mut f = fs::File::create(&tmp).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
        }
        f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    }
    fs::rename(&tmp, p).map_err(|e| e.to_string())
}

/// What Settings listens to, so an open window shows a report sent meanwhile
pub const CHANGED_EVENT: &str = "report-delivery-changed";

fn save<R: Runtime>(app: &AppHandle<R>, d: &Delivery) -> Result<(), String> {
    save_to(&path(app)?, d)?;
    let _ = app.emit(CHANGED_EVENT, view(Some(d)));
    Ok(())
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// What Settings shows: the server's name only, never the key
#[derive(Debug, Clone, Serialize, Default)]
pub struct DeliveryView {
    pub connected: bool,
    pub server: Option<String>,
    pub label: Option<String>,
    pub weekly: bool,
    pub last_sent: Option<String>,
    pub last_weekly: Option<String>,
    pub last_error: Option<String>,
}

fn view(d: Option<&Delivery>) -> DeliveryView {
    match d {
        None => DeliveryView::default(),
        Some(d) => DeliveryView {
            connected: true,
            server: url::Url::parse(&d.url).ok().and_then(|u| u.host_str().map(str::to_string)),
            label: d.label.clone(),
            weekly: d.weekly,
            last_sent: d.last_sent.clone(),
            last_weekly: d.last_weekly.clone(),
            last_error: d.last_error.clone(),
        },
    }
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600))
        .user_agent(concat!("Protokol/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())
}

/// The server's answer in words for the person; its body is never shown
fn status_text(status: u16) -> String {
    match status {
        401 | 403 => "Сервер не прийняв ключ цього Mac. Попросіть новий код підключення".into(),
        413 => "Звіт завеликий для сервера. Надішліть звіт без усього журналу".into(),
        429 => "Сервер тимчасово не приймає звіти: забагато за день".into(),
        507 => "На сервері закінчилося місце".into(),
        s => format!("Сервер не прийняв звіт (код {s})"),
    }
}

/// What went wrong on the network, for the journal: the kind and the chain of causes, without the address
fn cause(e: &reqwest::Error) -> String {
    let kind = if e.is_timeout() {
        "timeout"
    } else if e.is_connect() {
        "connect"
    } else if e.is_request() {
        "request"
    } else if e.is_body() {
        "body"
    } else {
        "other"
    };
    let mut parts = vec![kind.to_string()];
    let mut src = std::error::Error::source(e);
    while let Some(s) = src {
        parts.push(s.to_string());
        src = s.source();
    }
    parts.join(": ").chars().take(300).collect()
}

fn network_text(e: &reqwest::Error) -> String {
    log::warn!("REPORT-SERVER network: {}", cause(e));
    if e.is_timeout() {
        "Сервер не відповів вчасно".into()
    } else {
        "Немає зв'язку з сервером звітів. Перевірте, що Mac підключено до мережі".into()
    }
}

/// Sends a request; when the connection itself does not open (a network that just woke up or
/// stalled for a moment, a name not yet known), waits and tries again, twice at most. Nothing
/// was sent in that case, so a repeat cannot deliver a report twice
async fn send(make: impl Fn(&reqwest::Client) -> reqwest::RequestBuilder) -> Result<reqwest::Response, String> {
    send_with(make, &RETRY_AFTER, &|_| {}).await
}

/// `again(n)` is told before the n-th try (2, 3), so the form can say so
async fn send_with(make: impl Fn(&reqwest::Client) -> reqwest::RequestBuilder, pauses: &[Duration], again: &(dyn Fn(usize) + Sync)) -> Result<reqwest::Response, String> {
    let c = client()?;
    let mut pauses = pauses.iter();
    let mut tries = 1;
    loop {
        match make(&c).send().await {
            Ok(res) => return Ok(res),
            // also when the connection timed out: `is_connect` is about the stage, not the reason
            Err(e) if e.is_connect() => match pauses.next() {
                Some(pause) => {
                    log::warn!("REPORT-SERVER network, once more in {} s: {}", pause.as_secs(), cause(&e));
                    tokio::time::sleep(*pause).await;
                    tries += 1;
                    again(tries);
                }
                None => return Err(network_text(&e)),
            },
            Err(e) => return Err(network_text(&e)),
        }
    }
}

/// Where a report being sent is, for the form: «encrypt», «send», «retry» (with
/// the try's number), «done», «failed»
#[derive(Clone, Serialize)]
struct Step {
    step: &'static str,
    attempt: usize,
}

fn step<R: Runtime>(app: &AppHandle<R>, step: &'static str, attempt: usize) {
    let _ = app.emit("report-send-step", Step { step, attempt });
}

async fn ping(d: &Delivery) -> Result<(), String> {
    let res = send(|c| c.get(format!("{}/v1/ping", d.url)).bearer_auth(&d.key)).await?;
    if res.status().is_success() {
        Ok(())
    } else {
        Err(status_text(res.status().as_u16()))
    }
}

/// The zip encrypted to the server's key (age)
fn encrypt(to: &str, plain: &[u8]) -> Result<Vec<u8>, String> {
    let recipient: age::x25519::Recipient = to.parse().map_err(|_| "Ключ шифрування неправильний".to_string())?;
    age::encrypt(&recipient, plain).map_err(|e| format!("Звіт не зашифровано: {e}"))
}

fn too_big_text(size: u64) -> String {
    let mb = |b: u64| format!("{:.1}", b as f64 / 1024.0 / 1024.0).replace('.', ",");
    format!("Звіт завеликий для сервера: {} МБ, можна до {} МБ. Надішліть його без усього журналу або з меншою кількістю знімків", mb(size), MAX_BYTES / 1024 / 1024)
}

/// `told(step, try)` hears where the sending is (see `Step`); the weekly report tells nobody
async fn upload(told: &(dyn Fn(&'static str, usize) + Sync), d: &Delivery, zip: &Path, kind: &str) -> Result<u64, String> {
    let size = fs::metadata(zip).map_err(|_| "Файл звіту не знайдено".to_string())?.len();
    if size > MAX_BYTES {
        return Err(too_big_text(size));
    }
    told("encrypt", 1);
    let (zip, to) = (zip.to_path_buf(), d.to.clone());
    let body = tokio::task::spawn_blocking(move || fs::read(&zip).map_err(|e| e.to_string()).and_then(|plain| encrypt(&to, &plain)))
        .await
        .map_err(|e| e.to_string())??;
    let bytes = body.len() as u64;
    told("send", 1);
    let again = |n: usize| told("retry", n);
    let res = send_with(
        |c| {
            c.post(format!("{}/v1/reports", d.url))
                .bearer_auth(&d.key)
                .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
                .header("X-Protokol-Kind", kind)
                .header("X-Protokol-Version", env!("CARGO_PKG_VERSION"))
                .body(body.clone())
        },
        &RETRY_AFTER,
        &again,
    )
    .await?;
    if res.status().is_success() {
        Ok(bytes)
    } else {
        Err(status_text(res.status().as_u16()))
    }
}

// ===== Commands =====

#[tauri::command]
pub async fn api_report_delivery<R: Runtime>(app: AppHandle<R>) -> DeliveryView {
    view(load(&app).as_ref())
}

/// «Підключити»: the code is checked with the server before it is kept
#[tauri::command]
pub async fn api_report_delivery_connect<R: Runtime>(app: AppHandle<R>, code: String) -> Result<DeliveryView, String> {
    let mut d = parse_code(&code)?;
    ping(&d).await?;
    if let Some(old) = load(&app) {
        d.weekly = old.weekly;
        d.last_weekly = old.last_weekly;
    }
    save(&app, &d)?;
    log::info!("REPORT-SERVER connected");
    Ok(view(Some(&d)))
}

/// «Перевірити зв'язок»
#[tauri::command]
pub async fn api_report_delivery_check<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    let d = load(&app).ok_or("Сервер звітів не підключено")?;
    ping(&d).await
}

#[tauri::command]
pub async fn api_report_delivery_weekly<R: Runtime>(app: AppHandle<R>, on: bool) -> Result<DeliveryView, String> {
    let mut d = load(&app).ok_or("Сервер звітів не підключено")?;
    d.weekly = on;
    save(&app, &d)?;
    log::info!("REPORT-SERVER weekly {}", if on { "on" } else { "off" });
    Ok(view(Some(&d)))
}

/// «Відключити»: the key is forgotten
#[tauri::command]
pub async fn api_report_delivery_disconnect<R: Runtime>(app: AppHandle<R>) -> Result<DeliveryView, String> {
    let p = path(&app)?;
    if p.exists() {
        fs::remove_file(&p).map_err(|e| e.to_string())?;
    }
    log::info!("REPORT-SERVER disconnected");
    let _ = app.emit(CHANGED_EVENT, DeliveryView::default());
    Ok(DeliveryView::default())
}

#[derive(Debug, Serialize)]
pub struct SentReport {
    pub at: String,
    pub bytes: u64,
}

/// «Надіслати»: the zip just saved goes to the server
#[tauri::command]
pub async fn api_report_send<R: Runtime>(app: AppHandle<R>, path: String, general: Option<bool>) -> Result<SentReport, String> {
    let mut d = load(&app).ok_or("Сервер звітів не підключено. Підключіть його в Налаштуваннях → Конфіденційність")?;
    let zip = crate::report::saved_report(&path)?;
    let kind = if general.unwrap_or(false) { "work" } else { "problem" };
    let told = |s: &'static str, n: usize| step(&app, s, n);
    let result = upload(&told, &d, &zip, kind).await;
    step(&app, if result.is_ok() { "done" } else { "failed" }, 1);
    let at = now();
    match &result {
        Ok(bytes) => {
            d.last_sent = Some(at.clone());
            d.last_error = None;
            log::info!("REPORT-SENT {kind}, {} KB", bytes / 1024);
        }
        Err(e) => {
            d.last_error = Some(e.clone());
            log::warn!("REPORT-NOT-SENT {kind}: {e}");
        }
    }
    let _ = save(&app, &d);
    result.map(|bytes| SentReport { at, bytes })
}

#[derive(Debug, Serialize)]
pub struct SavedAndSent {
    pub path: String,
    pub code: String,
    pub bytes: u64,
    /// When it went; `None` when sending failed (then `error` says why)
    pub sent_at: Option<String>,
    pub error: Option<String>,
}

/// «Надіслати» in the report form: the zip is kept among the sent reports on
/// this Mac (not on the Desktop) and goes to the server. A failed sending
/// leaves the zip there, for «Спробувати ще раз».
#[tauri::command]
pub async fn api_report_save_and_send<R: Runtime>(
    app: AppHandle<R>,
    code: String,
    doing: Option<String>,
    what: String,
    expected: String,
    meeting_id: Option<String>,
    general: Option<bool>,
) -> Result<SavedAndSent, String> {
    load(&app).ok_or("Сервер звітів не підключено. Підключіть його в Налаштуваннях → Конфіденційність")?;
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?.join(SENT_DIR);
    let saved = crate::report::save_report(&code, doing.as_deref().unwrap_or(""), &what, &expected, meeting_id.as_deref(), &dir).await?;
    let sent = api_report_send(app, saved.path.clone(), general).await;
    prune_sent(&dir);
    Ok(match sent {
        Ok(s) => SavedAndSent { path: saved.path, code: saved.code, bytes: saved.bytes, sent_at: Some(s.at), error: None },
        Err(e) => SavedAndSent { path: saved.path, code: saved.code, bytes: saved.bytes, sent_at: None, error: Some(e) },
    })
}

/// «Показати надіслані»: the reports kept after sending
#[tauri::command]
pub async fn api_report_sent_folder<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?.join(SENT_DIR);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    crate::settings_extra::reveal_in_finder(&dir)
}

// ===== Once a week, when switched on =====

fn weekly_due(d: &Delivery, at: chrono::DateTime<chrono::Utc>) -> bool {
    d.weekly
        && d.last_weekly
            .as_deref()
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .map_or(true, |t| at - t.with_timezone(&chrono::Utc) >= WEEK)
}

/// The oldest sent weekly reports go, so a few stay to look at
fn prune_sent(dir: &Path) {
    let mut zips: Vec<PathBuf> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "zip")).collect();
    zips.sort_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok());
    while zips.len() > SENT_KEEP {
        let _ = fs::remove_file(zips.remove(0));
    }
}

async fn send_weekly(app: &AppHandle, mut d: Delivery) {
    let Some(state) = app.try_state::<crate::state::AppState>() else { return };
    let Ok(dir) = app.path().app_data_dir().map(|p| p.join(SENT_DIR)) else { return };
    let prepared = match crate::report::api_report_prepare(app.clone(), state, None, None, Some(false), None).await {
        Ok(p) => p,
        Err(e) => {
            log::warn!("REPORT-NOT-SENT weekly: not prepared: {e}");
            return;
        }
    };
    let saved = match crate::report::save_report(&prepared.code, "Щотижневий звіт про роботу програми", "", "", None, &dir).await {
        Ok(s) => s,
        Err(e) => {
            log::warn!("REPORT-NOT-SENT weekly: not saved: {e}");
            return;
        }
    };
    let at = now();
    if saved.bytes > MAX_BYTES {
        // It will not get smaller by itself within the week: this week's report
        // is left out instead of being put together again every few hours
        d.last_weekly = Some(at);
        d.last_error = Some(too_big_text(saved.bytes));
        log::warn!("REPORT-NOT-SENT weekly: too big, {} KB; next one in a week", saved.bytes / 1024);
        prune_sent(&dir);
        write_back(app, &d);
        return;
    }
    match upload(&|_, _| {}, &d, Path::new(&saved.path), "weekly").await {
        Ok(bytes) => {
            d.last_weekly = Some(at.clone());
            d.last_sent = Some(at);
            d.last_error = None;
            log::info!("REPORT-SENT weekly, {} KB", bytes / 1024);
        }
        Err(e) => {
            // Tried again in an hour; the week counts from the last one that went
            d.last_error = Some(e.clone());
            log::warn!("REPORT-NOT-SENT weekly: {e}");
        }
    }
    prune_sent(&dir);
    write_back(app, &d);
}

/// Settings may have changed meanwhile: only the times and the error are written back
fn write_back(app: &AppHandle, d: &Delivery) {
    if let Some(mut now_d) = load(app) {
        now_d.last_weekly = d.last_weekly.clone();
        now_d.last_sent = d.last_sent.clone();
        now_d.last_error = d.last_error.clone();
        let _ = save(app, &now_d);
    }
}

/// After a weekly report that did not go (no network, server away), the next
/// try waits this long, so a Mac offline for days does not put the whole
/// report together every hour
const WEEKLY_RETRY: Duration = Duration::from_secs(6 * 60 * 60);

/// Looks every hour, from a few minutes after the start, never while recording
pub fn start_weekly(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5 * 60)).await;
        let mut tried: Option<std::time::Instant> = None;
        loop {
            if let Some(d) = load(&app) {
                let waited = tried.map_or(true, |t| t.elapsed() >= WEEKLY_RETRY);
                if waited && weekly_due(&d, chrono::Utc::now()) && !crate::audio::recording_commands::is_recording().await {
                    tried = Some(std::time::Instant::now());
                    send_weekly(&app, d).await;
                }
            }
            tokio::time::sleep(Duration::from_secs(60 * 60)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;

    fn code(u: &str, k: &str, r: &str) -> String {
        let body = serde_json::json!({ "u": u, "k": k, "r": r, "n": "Сервер звітів" }).to_string();
        format!("{CODE_PREFIX}{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(body))
    }

    fn key() -> (age::x25519::Identity, String) {
        let id = age::x25519::Identity::generate();
        let r = id.to_public().to_string();
        (id, r)
    }

    const K: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz012345-_6789";

    #[test]
    fn a_good_code_gives_the_server_key_and_name() {
        let (_, r) = key();
        let d = parse_code(&format!("  {}\n", code("https://reports.example.org/protokol/", K, &r))).unwrap();
        assert_eq!(d.url, "https://reports.example.org/protokol");
        assert_eq!(d.key, K);
        assert_eq!(d.to, r);
        assert_eq!(d.label.as_deref(), Some("Сервер звітів"));
        assert!(!d.weekly);
    }

    #[test]
    fn plain_http_only_inside_tailscale_or_this_mac() {
        let (_, r) = key();
        assert!(parse_code(&code("http://100.81.10.20:8443", K, &r)).is_ok());
        assert!(parse_code(&code("http://127.0.0.1:8787", K, &r)).is_ok());
        assert!(parse_code(&code("http://reports.example.org", K, &r)).is_err());
        assert!(parse_code(&code("http://192.168.0.10", K, &r)).is_err());
        assert!(parse_code(&code("http://100.200.1.1", K, &r)).is_err());
        assert!(parse_code(&code("ftp://reports.example.org", K, &r)).is_err());
        assert!(parse_code(&code("https://user:pw@reports.example.org", K, &r)).is_err());
        assert!(parse_code(&code("https://reports.example.org/?x=1", K, &r)).is_err());
    }

    #[test]
    fn broken_codes_and_keys_are_refused() {
        let (_, r) = key();
        assert!(parse_code("").is_err());
        assert!(parse_code("prk1-!!!").is_err());
        assert!(parse_code(&code("https://reports.example.org", "short", &r)).is_err());
        assert!(parse_code(&code("https://reports.example.org", "has spaces and is long enough to pass 1234", &r)).is_err());
        assert!(parse_code(&code("https://reports.example.org", K, "age1notakey")).is_err());
        assert!(parse_code(&code("https://reports.example.org", K, &r)[..20]).is_err());
    }

    #[test]
    fn the_report_is_readable_only_with_the_server_key() {
        let (id, r) = key();
        let plain = b"PK\x03\x04 report bytes".to_vec();
        let sealed = encrypt(&r, &plain).unwrap();
        assert!(!sealed.windows(12).any(|w| w == b"report bytes"));
        assert_eq!(age::decrypt(&id, &sealed).unwrap(), plain);
        let (other, _) = key();
        assert!(age::decrypt(&other, &sealed).is_err());
    }

    #[test]
    fn the_settings_file_is_for_this_user_only_and_shows_no_key() {
        let dir = std::env::temp_dir().join(format!("protokol-send-{}", std::process::id()));
        let p = dir.join(FILE);
        let (_, r) = key();
        let d = parse_code(&code("https://reports.example.org", K, &r)).unwrap();
        save_to(&p, &d).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(load_from(&p), Some(d.clone()));
        let v = serde_json::to_string(&view(Some(&d))).unwrap();
        assert!(!v.contains(K), "{v}");
        assert!(v.contains("reports.example.org"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// The server opens reports with the `age` tool, not this crate: both must agree.
    /// Runs where `age` and `age-keygen` are installed, passes quietly elsewhere.
    #[test]
    fn the_age_tool_on_the_server_opens_what_the_app_seals() {
        use std::process::Command;
        let dir = std::env::temp_dir().join(format!("protokol-age-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let id = dir.join("identity.txt");
        let Ok(out) = Command::new("age-keygen").arg("-o").arg(&id).output() else { return };
        assert!(out.status.success());
        let text = fs::read_to_string(&id).unwrap();
        let to = text.lines().find_map(|l| l.strip_prefix("# public key: ")).unwrap().trim().to_string();
        let plain = b"PK\x03\x04 the report".to_vec();
        fs::write(dir.join("in.age"), encrypt(&to, &plain).unwrap()).unwrap();
        let out = Command::new("age").arg("-d").arg("-i").arg(&id).arg(dir.join("in.age")).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(out.stdout, plain);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A real report box, checked by hand after it is set up:
    /// `PROTOKOL_LIVE_CODE=<file with a connection code> cargo test --lib report_send::tests::live -- --ignored`.
    /// Sends one small test zip the way the app does; prints no key.
    #[tokio::test]
    #[ignore]
    async fn live_send_to_the_report_box() {
        let path = std::env::var("PROTOKOL_LIVE_CODE").expect("PROTOKOL_LIVE_CODE");
        let d = parse_code(&fs::read_to_string(path).unwrap()).unwrap();
        ping(&d).await.unwrap();
        let dir = std::env::temp_dir().join(format!("protokol-live-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let zip = dir.join("test.zip");
        {
            let mut z = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
            z.start_file("перевірка/зведення.txt", zip::write::SimpleFileOptions::default()).unwrap();
            std::io::Write::write_all(&mut z, format!("Перевірка доставки {}\n", chrono::Utc::now().to_rfc3339()).as_bytes()).unwrap();
            z.finish().unwrap();
        }
        let sent = upload(&|_, _| {}, &d, &zip, "test").await.unwrap();
        assert!(sent > 0);
        let _ = fs::remove_dir_all(&dir);
        println!("sent {sent} bytes to {}", view(Some(&d)).server.unwrap_or_default());
    }

    #[test]
    fn a_week_counts_from_the_last_weekly_report() {
        let (_, r) = key();
        let mut d = parse_code(&code("https://reports.example.org", K, &r)).unwrap();
        let at = chrono::Utc::now();
        assert!(!weekly_due(&d, at), "off by default");
        d.weekly = true;
        assert!(weekly_due(&d, at), "never sent yet");
        d.last_weekly = Some((at - chrono::Duration::days(3)).to_rfc3339());
        assert!(!weekly_due(&d, at));
        d.last_weekly = Some((at - chrono::Duration::days(7)).to_rfc3339());
        assert!(weekly_due(&d, at));
    }

    #[tokio::test]
    async fn a_failed_connection_is_tried_twice_more_and_its_cause_kept_without_the_address() {
        let tries = std::sync::atomic::AtomicUsize::new(0);
        let started = std::time::Instant::now();
        let pauses = [Duration::from_millis(60), Duration::from_millis(120)];
        // nothing listens on port 9 here
        let told = std::sync::Mutex::new(vec![]);
        let err = send_with(
            |c| {
                tries.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                c.get("http://127.0.0.1:9/v1/ping")
            },
            &pauses,
            &|n| told.lock().unwrap().push(n),
        )
        .await
        .unwrap_err();
        assert_eq!(tries.load(std::sync::atomic::Ordering::SeqCst), 3);
        assert_eq!(*told.lock().unwrap(), vec![2, 3]);
        assert!(started.elapsed() >= pauses[0] + pauses[1]);
        assert!(err.contains("зв'язку"), "{err}");
        let e = reqwest::Client::new().get("http://127.0.0.1:9/").send().await.unwrap_err();
        let why = cause(&e);
        assert!(why.starts_with("connect"), "{why}");
        assert!(!why.contains("127.0.0.1"), "{why}");
    }

    #[tokio::test]
    async fn a_connection_that_does_not_open_in_time_counts_as_a_failed_connection() {
        // 192.0.2.1 is a documentation address: nothing answers there
        let c = reqwest::Client::builder().no_proxy().connect_timeout(Duration::from_millis(300)).build().unwrap();
        let e = c.get("http://192.0.2.1:81/v1/ping").send().await.unwrap_err();
        assert!(e.is_connect(), "{}", cause(&e));
        assert!(!cause(&e).contains("192.0.2.1"), "{}", cause(&e));
    }

    #[test]
    fn a_report_too_big_for_the_mailbox_is_refused_with_its_size() {
        let t = too_big_text(30 * 1024 * 1024 + 300 * 1024);
        assert!(t.contains("30,3 МБ") && t.contains("до 24 МБ"), "{t}");
        assert!(MAX_BYTES < 25 * 1024 * 1024);
    }

    #[test]
    fn server_answers_become_plain_words() {
        assert!(status_text(401).contains("ключ"));
        assert!(status_text(413).contains("завеликий"));
        assert!(status_text(500).contains("500"));
    }
}
