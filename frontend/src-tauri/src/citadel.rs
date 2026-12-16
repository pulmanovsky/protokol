//! «Надіслати в Citadel»: a held meeting filed into the organisation's Citadel, with
//! what each person said (Citadel Integration API 1.0).
//!
//! Nothing goes until the address, the key id and the secret are entered in
//! Settings → Дані → Citadel, and then only when the secretary
//! presses «Надіслати» on a meeting after seeing who and what goes. The
//! secret lives only in the Keychain. Only https is spoken (a plain http
//! address is turned into https; test copies built with `citadel-http` may
//! speak http inside the local network), redirects are not followed, and the
//! server's answer is read for its status and a few known fields alone:
//! nothing it says is run, and its text is never shown as it is.
//!
//! The server's key is pinned (see [`tls`]): on connecting, the SHA-256 of
//! its public key is kept, and afterwards only a server holding that key is
//! spoken to, whatever certificates macOS trusts. A server whose certificate
//! no authority vouches for (a self-signed one in the local network) is
//! pinned only when the secretary confirms its fingerprint.
//!
//! Every request is signed: HMAC-SHA256 over the time, a fresh nonce, the
//! method, the path and the SHA-256 of the exact body bytes sent. A meeting
//! keeps one `external_id` (a random UUID), so sending it again updates it in
//! Citadel instead of copying it. Without a network the exact request waits
//! in `citadel_sends` and is repeated later with a new signature; once
//! Citadel answers for good, the kept copy is cleared.

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, Runtime};

use citadel_reqwest as web;

const FILE: &str = "citadel.json";
/// Keychain account of the secret (service «Protokol», as the other secrets)
const SECRET_ACCOUNT: &str = "citadel_secret";

// Limits of the API (Citadel Integration API 1.0)
const MAX_PEOPLE: usize = 40;
const MAX_TEXT: usize = 20_000;
const MAX_ALL_TEXT: usize = 300_000;
const MAX_BODY: usize = 2 * 1024 * 1024;
const MAX_TITLE: usize = 255;
const MAX_NAME: usize = 150;
const MAX_EXTERNAL_ID: usize = 200;

/// Pauses before the repeats of a meeting that waits for the network
const RETRY_MINUTES: [i64; 6] = [1, 2, 5, 10, 30, 60];
/// How often waiting meetings are looked at
const QUEUE_TICK: Duration = Duration::from_secs(60);
/// The most of an answer read; the rest is never looked at
const MAX_ANSWER: usize = 64 * 1024;

pub const CHANGED_EVENT: &str = "citadel-changed";
/// A meeting that waited went, or was refused, by itself: the app tells the secretary
pub const QUEUE_EVENT: &str = "citadel-queue-result";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct QueueResult {
    meeting_id: String,
    state: String,
    message: String,
}

// ===== Connection =====

/// What is kept in the app's folder: never the secret
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
struct Conn {
    url: String,
    key_id: String,
    #[serde(default)]
    expires_at: Option<String>,
    #[serde(default)]
    checked_at: Option<String>,
    /// The secretary's own login in Citadel: «Я» in the document goes under it
    #[serde(default)]
    me: Option<String>,
    /// SHA-256 of the server's public key (SPKI), «AB:CD:…»: only this key is accepted
    #[serde(default)]
    pin: Option<String>,
}

impl Conn {
    /// What a waiting meeting is tied to: the server and the key it was signed with
    fn id(&self) -> String {
        format!("{} {}", self.url, self.key_id)
    }
}

/// Plain http to a server in the local network: test copies only
pub const HTTP_ALLOWED: bool = cfg!(feature = "citadel-http");

/// Marks a test copy that speaks plain http: docs/RELEASING.md checks a
/// release binary for this text
#[cfg(feature = "citadel-http")]
#[used]
static TEST_BUILD_MARK: [u8; 23] = *b"citadel-http-test-build";

/// A connection this build may use. A plain http one saved by an earlier
/// test copy is refused in a release build
fn usable(c: &Conn) -> Result<(), String> {
    if c.url.starts_with("http://") && !HTTP_ALLOWED {
        return Err("Citadel підключено без шифрування (http). Ця версія надсилає лише захищеним з’єднанням https: підключіть Citadel знову з адресою https у Налаштуваннях → Дані → Citadel".into());
    }
    Ok(())
}
fn is_local(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]")
}

/// A server in the local network (private IPv4, IPv6 unique-local, «.local»):
/// http is allowed there for a test, and Settings says the link is unencrypted
fn is_lan(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']');
    if h.ends_with(".local") {
        return true;
    }
    match h.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => v4.is_private() || v4.is_link_local(),
        Ok(std::net::IpAddr::V6(v6)) => (v6.segments()[0] & 0xfe00) == 0xfc00,
        Err(_) => false,
    }
}

/// The base address: https, no user, query or fragment; a plain http address
/// of a real server is turned into https (texts never go unencrypted)
fn check_url(raw: &str) -> Result<String, String> {
    let wrong = || "Адреса Citadel неправильна. Приклад: https://citadel.example.com".to_string();
    let raw = raw.trim();
    let with_scheme = if raw.contains("://") { raw.to_string() } else { format!("https://{raw}") };
    let mut url = url::Url::parse(&with_scheme).map_err(|_| wrong())?;
    let host = url.host_str().unwrap_or_default().to_string();
    if host.is_empty() || !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return Err(wrong());
    }
    match url.scheme() {
        "https" => {}
        "http" if HTTP_ALLOWED && (is_local(&host) || is_lan(&host)) => {}
        "http" => {
            url.set_scheme("https").map_err(|_| wrong())?;
            if url.port() == Some(80) {
                let _ = url.set_port(None);
            }
        }
        _ => return Err(wrong()),
    }
    // An address copied with the API's own path («…/v1/meetings») keeps only its base
    let base = url.path().trim_end_matches('/').to_string();
    for tail in ["/v1/meetings", "/v1/ping", "/v1"] {
        if let Some(rest) = base.strip_suffix(tail) {
            url.set_path(if rest.is_empty() { "/" } else { rest });
            break;
        }
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

fn check_key_id(raw: &str) -> Result<String, String> {
    let k = raw.trim();
    if k.is_empty() || k.len() > 200 || !k.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("Ідентифікатор ключа неправильний. Скопіюйте його з Citadel повністю".into());
    }
    Ok(k.to_string())
}

fn check_secret(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.len() < 16 || s.len() > 512 || s.chars().any(|c| c.is_control()) {
        return Err("Секрет неправильний. Скопіюйте його з Citadel повністю".into());
    }
    Ok(s.to_string())
}

fn path<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf, String> {
    Ok(app.path().app_data_dir().map_err(|e| e.to_string())?.join(FILE))
}

fn load_from(p: &Path) -> Option<Conn> {
    fs::read_to_string(p).ok().and_then(|t| serde_json::from_str(&t).ok())
}

fn load<R: Runtime>(app: &AppHandle<R>) -> Option<Conn> {
    load_from(&path(app).ok()?)
}

fn save_to(p: &Path, c: &Conn) -> Result<(), String> {
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = p.with_extension("tmp");
    let text = serde_json::to_string_pretty(c).map_err(|e| e.to_string())?;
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

fn secret() -> Result<String, String> {
    crate::database::secrets::get_secret(SECRET_ACCOUNT)?.ok_or_else(|| "Секрет Citadel не знайдено у Keychain. Підключіть Citadel знову в Налаштуваннях".to_string())
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// What Settings shows: the server's name, never the key or the secret
#[derive(Debug, Clone, Serialize, Default)]
pub struct ConnView {
    pub connected: bool,
    pub server: Option<String>,
    pub expires_at: Option<String>,
    pub checked_at: Option<String>,
    pub me: Option<String>,
    /// Meetings that wait for the network
    pub waiting: i64,
    /// Plain http (a test server in the local network): texts go unencrypted
    pub unencrypted: bool,
    /// The pinned key of the server, «AB:CD:…»
    pub fingerprint: Option<String>,
    /// The server answered with another key than the pinned one: its fingerprint
    pub cert_changed: Option<String>,
    /// Saved as plain http, which this build does not speak
    pub http_refused: bool,
}

fn view(c: Option<&Conn>, waiting: i64) -> ConnView {
    match c {
        None => ConnView::default(),
        Some(c) => ConnView {
            connected: true,
            server: url::Url::parse(&c.url).ok().and_then(|u| u.host_str().map(str::to_string)),
            expires_at: c.expires_at.clone(),
            checked_at: c.checked_at.clone(),
            me: c.me.clone(),
            waiting,
            unencrypted: c.url.starts_with("http://"),
            fingerprint: c.pin.clone(),
            cert_changed: tls::changed(c),
            http_refused: usable(c).is_err(),
        },
    }
}

// ===== The server's key =====

/// Citadel's TLS: the server's public key is pinned.
///
/// On connecting nothing is pinned yet: a certificate macOS trusts is taken
/// and its key's fingerprint kept; one no authority vouches for is refused
/// with its fingerprint, which the secretary may confirm (after comparing
/// it with what Citadel's administrator gives). From then on only that key is
/// accepted, whatever certificates macOS trusts; another key is refused
/// before a byte of the meeting goes, and Settings shows the new fingerprint.
pub(crate) mod tls {
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use rustls::{DigitallySignedStruct, SignatureScheme};
    use sha2::{Digest, Sha256};
    use std::sync::{Arc, Mutex};

    /// The key a server showed and whether macOS trusts its certificate
    #[derive(Debug, Clone, PartialEq)]
    pub struct Seen {
        pub fingerprint: String,
        pub trusted: bool,
    }

    #[derive(Debug, Clone, PartialEq)]
    pub enum Problem {
        /// Nothing pinned yet, and no authority vouches for the certificate
        Untrusted(String),
        /// Another key than the pinned one
        Changed(String),
    }

    impl Problem {
        pub fn kind(&self) -> &'static str {
            match self {
                Problem::Untrusted(_) => "untrusted",
                Problem::Changed(_) => "changed",
            }
        }

        pub fn text(&self) -> String {
            match self {
                Problem::Untrusted(_) => "Сертифікат сервера Citadel не підтверджено жодним центром сертифікації. Нараду не надіслано: підключіть Citadel знову в Налаштуваннях → Дані → Citadel".into(),
                Problem::Changed(_) => "Сертифікат сервера Citadel змінився. Нараду не надіслано: перевірте Налаштування → Дані → Citadel".into(),
            }
        }
    }

    /// «AB:CD:…»: SHA-256 of the certificate's SubjectPublicKeyInfo, as
    /// `openssl x509 -pubkey -noout | openssl pkey -pubin -outform der | openssl dgst -sha256` gives it
    pub fn fingerprint(cert: &CertificateDer<'_>) -> Option<String> {
        let ee = webpki::EndEntityCert::try_from(cert).ok()?;
        Some(colons(&Sha256::digest(ee.subject_public_key_info().as_ref())))
    }

    pub fn colons(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
    }

    /// A fingerprint as typed or pasted: any case, with or without colons or spaces
    pub fn normalise(raw: &str) -> Option<String> {
        let hex: String = raw.chars().filter(|c| !matches!(c, ':' | ' ' | '-')).collect();
        if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let bytes: Vec<u8> = (0..32).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap_or(0)).collect();
        Some(colons(&bytes))
    }

    #[derive(Debug, Default)]
    struct State {
        seen: Option<Seen>,
        problem: Option<Problem>,
    }

    #[derive(Debug)]
    struct Verifier {
        pin: Option<String>,
        platform: Arc<dyn ServerCertVerifier>,
        provider: Arc<rustls::crypto::CryptoProvider>,
        state: Arc<Mutex<State>>,
    }

    /// Decides on one certificate; `platform` is whether macOS trusts it
    pub(crate) fn decide(pin: Option<&str>, fingerprint: &str, trusted: bool) -> Result<(), Problem> {
        match pin {
            Some(p) if p == fingerprint => Ok(()),
            Some(_) => Err(Problem::Changed(fingerprint.to_string())),
            None if trusted => Ok(()),
            None => Err(Problem::Untrusted(fingerprint.to_string())),
        }
    }

    impl ServerCertVerifier for Verifier {
        fn verify_server_cert(
            &self,
            end_entity: &CertificateDer<'_>,
            intermediates: &[CertificateDer<'_>],
            server_name: &ServerName<'_>,
            ocsp_response: &[u8],
            now: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            let fp = fingerprint(end_entity).ok_or(rustls::Error::InvalidCertificate(rustls::CertificateError::BadEncoding))?;
            let trusted = self.platform.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now).is_ok();
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.seen = Some(Seen { fingerprint: fp.clone(), trusted });
            match decide(self.pin.as_deref(), &fp, trusted) {
                Ok(()) => Ok(ServerCertVerified::assertion()),
                Err(p) => {
                    st.problem = Some(p);
                    Err(rustls::Error::General("Citadel certificate refused".into()))
                }
            }
        }

        fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
        }

        fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.provider.signature_verification_algorithms.supported_schemes()
        }
    }

    /// One request's check: what the server showed and why it was refused
    pub struct Check {
        pin: Option<String>,
        state: Arc<Mutex<State>>,
    }

    impl Check {
        pub fn new(pin: Option<String>) -> Self {
            Check { pin, state: Arc::default() }
        }

        pub fn config(&self) -> Result<rustls::ClientConfig, String> {
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let platform = Arc::new(rustls_platform_verifier::Verifier::new(provider.clone()).map_err(|e| e.to_string())?);
            let verifier = Verifier { pin: self.pin.clone(), platform, provider: provider.clone(), state: self.state.clone() };
            Ok(rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .map_err(|e| e.to_string())?
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(verifier))
                .with_no_client_auth())
        }

        pub fn seen(&self) -> Option<Seen> {
            self.state.lock().ok()?.seen.clone()
        }

        pub fn problem(&self) -> Option<Problem> {
            self.state.lock().ok()?.problem.clone()
        }
    }

    /// The last key seen that differs from the pinned one, per connection
    static CHANGED: Mutex<Option<(String, String)>> = Mutex::new(None);

    pub(super) fn note_changed(c: &super::Conn, fingerprint: Option<&str>) {
        if let Ok(mut g) = CHANGED.lock() {
            *g = fingerprint.map(|f| (c.id(), f.to_string()));
        }
    }

    pub(super) fn changed(c: &super::Conn) -> Option<String> {
        let g = CHANGED.lock().ok()?;
        g.as_ref().filter(|(id, f)| *id == c.id() && Some(f) != c.pin.as_ref()).map(|(_, f)| f.clone())
    }
}

// ===== Signing =====

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `sha256=<hex>` of HMAC-SHA256(secret, "<ts>\n<nonce>\n<METHOD>\n<path>\n<sha256 hex of body>")
fn signature(secret: &str, ts: &str, nonce: &str, method: &str, path: &str, body: &[u8]) -> String {
    let message = format!("{ts}\n{nonce}\n{method}\n{path}\n{}", hex(&Sha256::digest(body)));
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes a key of any size");
    mac.update(message.as_bytes());
    format!("sha256={}", hex(&mac.finalize().into_bytes()))
}

fn client(check: &tls::Check) -> Result<web::Client, String> {
    web::Client::builder()
        .tls_backend_preconfigured(check.config()?)
        .redirect(web::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(120))
        .user_agent(concat!("Protokol/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())
}

/// What Citadel answered: the status and the few fields that are read
#[derive(Debug, Default, Clone, Deserialize)]
struct Answer {
    #[serde(skip)]
    status: u16,
    #[serde(skip)]
    retry_after: Option<u64>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    field: Option<String>,
    #[serde(default)]
    kept_as_edited: Option<i64>,
    #[serde(default)]
    expires_at: Option<String>,
}

enum Net {
    Answered(Answer),
    /// No answer at all: the network, a timeout
    NoAnswer(String),
    /// The server's certificate was refused before anything was sent
    Cert(tls::Problem),
}

/// One signed request. Returns also the fingerprint of the key the server
/// showed (none for plain http)
async fn request(c: &Conn, secret: &str, method: web::Method, endpoint: &str, body: Vec<u8>) -> Result<(Net, Option<tls::Seen>), String> {
    let url = format!("{}{}", c.url, endpoint);
    let path = url::Url::parse(&url).map_err(|e| e.to_string())?.path().to_string();
    let ts = chrono::Utc::now().timestamp().to_string();
    let nonce = uuid::Uuid::new_v4().to_string();
    let sig = signature(secret, &ts, &nonce, method.as_str(), &path, &body);
    let check = tls::Check::new(c.pin.clone());
    let mut req = client(&check)?
        .request(method, &url)
        .header("X-Citadel-Key", &c.key_id)
        .header("X-Citadel-Timestamp", &ts)
        .header("X-Citadel-Nonce", &nonce)
        .header("X-Citadel-Signature", sig);
    if !body.is_empty() {
        req = req.header(web::header::CONTENT_TYPE, "application/json").body(body);
    }
    let res = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            if let Some(problem) = check.problem() {
                log::warn!("CITADEL certificate refused: {}", problem.kind());
                return Ok((Net::Cert(problem), check.seen()));
            }
            log::warn!("CITADEL network: {}", if e.is_timeout() { "timeout" } else if e.is_connect() { "connect" } else { "other" });
            return Ok((Net::NoAnswer(if e.is_timeout() { "Citadel не відповів вчасно".into() } else { "Немає зв’язку з Citadel".into() }), check.seen()));
        }
    };
    let status = res.status().as_u16();
    let retry_after = res.headers().get(web::header::RETRY_AFTER).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
    let mut bytes = Vec::new();
    let mut res = res;
    while let Ok(Some(chunk)) = res.chunk().await {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > MAX_ANSWER {
            break;
        }
    }
    let mut a: Answer = serde_json::from_slice(&bytes).unwrap_or_default();
    a.status = status;
    a.retry_after = retry_after;
    Ok((Net::Answered(a), check.seen()))
}

/// The meaning of an error code, in words for the secretary
fn code_text(code: &str) -> &'static str {
    match code {
        "required" => "не заповнено",
        "not_text" => "має бути текстом",
        "too_long" => "задовге",
        "not_an_email" => "неправильний email",
        "sent_twice" => "повторюється",
        "not_a_time" => "неправильний час",
        "time_zone_required" => "немає часового поясу",
        "not_held_yet" => "нарада ще не відбулася",
        "too_long_ago" => "нарада була надто давно",
        "wrong_length" => "неправильна довжина",
        "not_an_https_link" => "посилання має починатися з https",
        "no_texts" => "немає жодного тексту",
        "too_many_people" => "забагато людей",
        "not_a_list" | "not_an_object" | "not_a_boolean" | "invalid_json" => "неправильний формат",
        _ => "неправильне значення",
    }
}

/// «people[1].email» → «Email (Олена)», with the logins in the order sent
fn field_text(field: &str, names: &[String]) -> String {
    let clean: String = field.chars().filter(|c| c.is_ascii_alphanumeric() || "[]._".contains(*c)).take(60).collect();
    if let Some(rest) = clean.strip_prefix("people[") {
        if let Some((i, tail)) = rest.split_once(']') {
            if let Some(name) = i.parse::<usize>().ok().and_then(|i| names.get(i)) {
                let what = match tail.trim_start_matches('.') {
                    "email" => "Email",
                    "full_name" => "ПІБ",
                    "text" => "Текст",
                    "username" => "Логін",
                    _ => "Дані",
                };
                return format!("{what} ({name})");
            }
        }
    }
    match clean.as_str() {
        "title" => "Назва наради".into(),
        "started_at" => "Початок наради".into(),
        "ended_at" => "Кінець наради".into(),
        "link" => "Посилання на дзвінок".into(),
        "people" => "Учасники".into(),
        "external_id" => "Ідентифікатор наради".into(),
        "" => "Запит".into(),
        other => other.to_string(),
    }
}

/// What a final answer (not one to repeat) means for the secretary
fn refusal_text(a: &Answer, names: &[String]) -> String {
    let code = a.error.as_deref().unwrap_or_default();
    match a.status {
        400 => format!("Citadel не прийняв нараду: {} — {}", field_text(a.field.as_deref().unwrap_or_default(), names), code_text(code)),
        401 => "Citadel не прийняв ключ: він неправильний, відкликаний або закінчився, або годинник цього Mac відстає чи поспішає більш ніж на 5 хвилин".into(),
        409 if code == "sent_from_another_computer" => "Цю нараду вже надіслано з іншого комп’ютера".into(),
        409 => "Ця нарада в Citadel уже завершена або скасована, змінити її звідси не можна".into(),
        410 => "Цю нараду видалено в Citadel".into(),
        413 => "Нарада завелика для Citadel (більше 2 МБ)".into(),
        s => format!("Citadel не прийняв нараду (код {s})"),
    }
}

/// An answer worth repeating later: overload, a server error
fn repeatable(status: u16) -> bool {
    status == 429 || status >= 500
}

// ===== What goes =====

/// Not a person: an unnamed voice, short remarks, an unconfirmed name
fn is_person(name: &str) -> bool {
    let n = name.trim();
    !(n.is_empty() || n.starts_with("Спікер") || n == crate::speakers::commands::REMARKS || n.ends_with('?'))
}

/// Characters as Citadel counts them: a line break and each of < > & as their HTML forms
fn citadel_len(text: &str) -> usize {
    text.chars()
        .map(|c| match c {
            '\n' => 6,
            '&' => 5,
            '<' | '>' => 4,
            _ => 1,
        })
        .sum()
}

fn clip(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// A person's block of the document as the meeting page reads it
/// (`documentSections` + `sectionPlain` in the interface): the name after
/// «ВИСТУПИЛИ:» and the points as «– …»
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Block {
    pub name: String,
    pub text: String,
}

/// One person of the document, as the sheet shows them
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PersonView {
    /// The name in the document: sent as the login and the full name
    pub speaker: String,
    pub text: String,
    pub chars: usize,
    /// Why this person cannot go, in words; `None` when ready
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SendView {
    pub state: String,
    pub sent_at: Option<String>,
    pub next_try_at: Option<String>,
    pub kept_as_edited: Option<i64>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub title: String,
    pub started_at: String,
    pub ended_at: String,
    /// The Google Meet call of the recording, when it was made in the app's Meet window
    pub link: Option<String>,
    pub people: Vec<PersonView>,
    /// Blocks that do not go: an unnamed voice or a name not confirmed
    pub skipped: Vec<String>,
    /// What stops the whole meeting from going, in words
    pub problems: Vec<String>,
    pub sent: Option<SendView>,
}

/// The people's blocks that go, in the document's order; one person's two blocks become one text
fn people_of(blocks: &[Block], me: Option<&str>) -> (Vec<PersonView>, Vec<String>) {
    let me_label = crate::speakers::commands::ME_LABEL;
    let mut people: Vec<(String, Vec<String>)> = Vec::new();
    let mut skipped = Vec::new();
    for b in blocks {
        let name = b.name.trim();
        let text = b.text.trim();
        if !is_person(name) {
            if !name.is_empty() && !skipped.iter().any(|s| s == name) {
                skipped.push(name.to_string());
            }
            continue;
        }
        if text.is_empty() {
            continue;
        }
        match people.iter_mut().find(|(n, _)| n == name) {
            Some((_, t)) => t.push(text.to_string()),
            None => people.push((name.to_string(), vec![text.to_string()])),
        }
    }
    let people = people
        .into_iter()
        .map(|(speaker, texts)| {
            let text = texts.join("\n");
            let chars = citadel_len(&text);
            // «Я» is the secretary: their own login from Settings
            let (speaker, problem) = match (speaker == me_label, me.map(str::trim).filter(|m| !m.is_empty())) {
                (true, Some(m)) => (m.to_string(), person_problem(m, chars)),
                (true, None) => (speaker, Some("Вкажіть своє ім’я в Citadel у Налаштуваннях → Дані → Citadel".to_string())),
                (false, _) => (speaker.clone(), person_problem(&speaker, chars)),
            };
            PersonView { problem, speaker, text, chars }
        })
        .collect();
    (people, skipped)
}

fn person_problem(name: &str, chars: usize) -> Option<String> {
    if name.chars().count() > MAX_NAME {
        Some(format!("Ім’я задовге: до {MAX_NAME} знаків"))
    } else if chars > MAX_TEXT {
        Some(format!("Текст задовгий: {} знаків з {}", fmt_n(chars), fmt_n(MAX_TEXT)))
    } else {
        None
    }
}

fn fmt_n(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('\u{a0}');
        }
        out.push(c);
    }
    out
}

fn meeting_problems(people: &[PersonView]) -> Vec<String> {
    let mut p = Vec::new();
    if people.is_empty() {
        p.push("У документі немає жодного блоку названої людини. Спершу створіть документ і назвіть спікерів".into());
    }
    if people.len() > MAX_PEOPLE {
        p.push(format!("Забагато людей: {} з {MAX_PEOPLE}", people.len()));
    }
    let all: usize = people.iter().map(|x| x.chars).sum();
    if all > MAX_ALL_TEXT {
        p.push(format!("Тексти разом задовгі: {} знаків з {}", fmt_n(all), fmt_n(MAX_ALL_TEXT)));
    }
    p
}

fn parse_time(s: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(s)
        .or_else(|_| chrono::DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f%:z"))
        .map(|d| d.with_timezone(&chrono::Utc))
        .ok()
}

fn local(t: chrono::DateTime<chrono::Utc>) -> String {
    t.with_timezone(&chrono::Local).to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

/// When the meeting began and ended: from the recording's own metadata.json
/// (written at the start) when it is there; else the meeting was saved at its
/// end and lasted as long as its sound
async fn times(pool: &SqlitePool, meeting_id: &str, created: &str, folder: Option<&str>) -> (chrono::DateTime<chrono::Utc>, chrono::DateTime<chrono::Utc>) {
    let saved = parse_time(created).unwrap_or_else(chrono::Utc::now);
    let length: Option<f64> = sqlx::query_scalar("SELECT MAX(COALESCE(audio_end_time, audio_start_time)) FROM transcripts WHERE meeting_id = ?")
        .bind(meeting_id)
        .fetch_one(pool)
        .await
        .ok()
        .flatten();
    let length = chrono::Duration::milliseconds((length.unwrap_or(0.0).max(0.0) * 1000.0) as i64);
    let meta = folder.and_then(|f| fs::read_to_string(Path::new(f).join("metadata.json")).ok()).and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    let started = meta.as_ref().and_then(|m| m.get("created_at")?.as_str().and_then(parse_time));
    let ended = meta.as_ref().and_then(|m| m.get("completed_at")?.as_str().and_then(parse_time));
    match (started, ended) {
        (Some(s), Some(e)) if e > s => (s, e),
        (Some(s), _) => (s, if length > chrono::Duration::zero() { s + length } else { saved.max(s) }),
        _ => (saved - length, saved),
    }
}

/// The recording's Google Meet call, as the recording saved it (only a meeting's own address goes)
fn meet_link_of(folder: &str) -> Option<String> {
    let text = fs::read_to_string(Path::new(folder).join("metadata.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let link = v.get("meet_link")?.as_str()?.trim();
    let code = link.strip_prefix("https://meet.google.com/")?;
    crate::meet::links::is_meeting_code(code).then(|| link.to_string())
}

async fn send_view(pool: &SqlitePool, meeting_id: &str) -> Option<SendView> {
    sqlx::query_as::<_, (String, Option<String>, Option<String>, Option<i64>, Option<String>)>(
        "SELECT state, sent_at, next_try_at, kept_as_edited, last_error FROM citadel_sends WHERE meeting_id = ?",
    )
    .bind(meeting_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .map(|(state, sent_at, next_try_at, kept_as_edited, last_error)| SendView { state, sent_at, next_try_at, kept_as_edited, last_error })
}

pub async fn preview(pool: &SqlitePool, meeting_id: &str, blocks: &[Block], me: Option<&str>) -> Result<Preview, String> {
    let (title, created, folder): (String, String, Option<String>) = sqlx::query_as("SELECT title, CAST(created_at AS TEXT), folder_path FROM meetings WHERE id = ?")
        .bind(meeting_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("Нараду не знайдено")?;
    let (people, skipped) = people_of(blocks, me);
    let (started, ended) = times(pool, meeting_id, &created, folder.as_deref()).await;
    Ok(Preview {
        problems: meeting_problems(&people),
        title,
        started_at: local(started),
        ended_at: local(ended),
        link: folder.as_deref().and_then(meet_link_of),
        people,
        skipped,
        sent: send_view(pool, meeting_id).await,
    })
}

#[derive(Serialize)]
struct PersonOut<'a> {
    /// Not known in Protokol: left out (Citadel recognises the person by login and name)
    #[serde(skip_serializing_if = "Option::is_none")]
    email: Option<&'a str>,
    full_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    username: Option<String>,
    text: &'a str,
}

#[derive(Serialize)]
struct MeetingOut<'a> {
    external_id: &'a str,
    title: String,
    started_at: &'a str,
    ended_at: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    link: Option<&'a str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    dry_run: bool,
    people: Vec<PersonOut<'a>>,
}

/// The exact request body; fails with the reasons when something is not ready
fn body(p: &Preview, external_id: &str, dry_run: bool) -> Result<Vec<u8>, String> {
    let mut problems = p.problems.clone();
    for x in &p.people {
        if let Some(why) = &x.problem {
            problems.push(format!("{}: {why}", x.speaker));
        }
    }
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    let out = MeetingOut {
        external_id: &external_id[..external_id.len().min(MAX_EXTERNAL_ID)],
        title: clip(if p.title.trim().is_empty() { "Нарада" } else { p.title.trim() }, MAX_TITLE),
        started_at: &p.started_at,
        ended_at: &p.ended_at,
        link: p.link.as_deref(),
        dry_run,
        people: p
            .people
            .iter()
            // Only the name in the document: it is both the login and the full name (Meet names never go)
            .map(|x| PersonOut {
                email: None,
                full_name: clip(x.speaker.trim(), MAX_NAME),
                username: Some(clip(x.speaker.trim(), MAX_NAME)),
                text: &x.text,
            })
            .collect(),
    };
    let bytes = serde_json::to_vec(&out).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_BODY {
        return Err("Нарада завелика для Citadel (більше 2 МБ)".into());
    }
    Ok(bytes)
}

fn names_of(body: &[u8]) -> Vec<String> {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("people")?.as_array().map(|a| a.iter().map(|p| p.get("username").and_then(|n| n.as_str()).unwrap_or_default().to_string()).collect()))
        .unwrap_or_default()
}

// ===== Sending =====

/// One sending at a time: the button and the queue never send one meeting twice at once
static SENDING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendResult {
    /// «sent», «waiting» (will go by itself later) or «refused»
    pub state: String,
    pub message: String,
    pub kept_as_edited: Option<i64>,
}

async fn set_row(pool: &SqlitePool, meeting_id: &str, state: &str, body: Option<&[u8]>, next_try_at: Option<String>, last_error: Option<&str>, kept: Option<i64>) {
    let sent_at = (state == "sent").then(now);
    let body = body.map(|b| String::from_utf8_lossy(b).into_owned());
    let tries_sql = if state == "waiting" { "tries + 1" } else { "0" };
    let sql = format!(
        "UPDATE citadel_sends SET state = ?, body = ?, next_try_at = ?, last_error = ?, kept_as_edited = COALESCE(?, kept_as_edited),
         sent_at = COALESCE(?, sent_at), tries = {tries_sql}, updated_at = ? WHERE meeting_id = ?"
    );
    if let Err(e) = sqlx::query(&sql).bind(state).bind(body).bind(next_try_at).bind(last_error).bind(kept).bind(sent_at).bind(now()).bind(meeting_id).execute(pool).await {
        log::warn!("CITADEL state not saved: {e}");
    }
}

fn next_try(tries: i64, retry_after: Option<u64>) -> String {
    let minutes = RETRY_MINUTES[(tries.max(0) as usize).min(RETRY_MINUTES.len() - 1)];
    let wait = match retry_after {
        Some(s) => chrono::Duration::seconds(s.min(24 * 3600) as i64).max(chrono::Duration::seconds(30)),
        None => chrono::Duration::minutes(minutes),
    };
    (chrono::Utc::now() + wait).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Sends the kept body of a meeting with a fresh signature and records what happened
async fn deliver(pool: &SqlitePool, c: &Conn, meeting_id: &str, body: Vec<u8>, tries: i64) -> Result<SendResult, String> {
    let secret = secret()?;
    let names = names_of(&body);
    let people = names.len();
    usable(c)?;
    let (net, _) = request(c, &secret, web::Method::POST, "/v1/meetings", body.clone()).await?;
    let result = match net {
        Net::Cert(problem) => {
            let why = problem.text();
            if let tls::Problem::Changed(fp) = &problem {
                tls::note_changed(c, Some(fp));
            }
            set_row(pool, meeting_id, "waiting", Some(&body), Some(next_try(tries, None)), Some(&why), None).await;
            SendResult { state: "waiting".into(), message: why, kept_as_edited: None }
        }
        Net::NoAnswer(why) => {
            let when = next_try(tries, None);
            set_row(pool, meeting_id, "waiting", Some(&body), Some(when), Some(&why), None).await;
            SendResult { state: "waiting".into(), message: format!("{why}. Нарада надішлеться сама, щойно з’явиться зв’язок"), kept_as_edited: None }
        }
        Net::Answered(a) if a.status == 200 || a.status == 201 => {
            set_row(pool, meeting_id, "sent", None, None, None, a.kept_as_edited).await;
            log::info!("CITADEL sent: {} people, status {}", people, a.status);
            let msg = match a.kept_as_edited {
                Some(n) if n > 0 => format!("Нараду надіслано в Citadel. Тексти, вже виправлені там ({n}), залишено як є"),
                _ => "Нараду надіслано в Citadel. Вона чекає там на перевірку".into(),
            };
            SendResult { state: "sent".into(), message: msg, kept_as_edited: a.kept_as_edited }
        }
        Net::Answered(a) if repeatable(a.status) => {
            let why = if a.status == 429 { "Citadel тимчасово не приймає наради: забагато запитів" } else { "Citadel тимчасово недоступний" };
            let when = next_try(tries, a.retry_after);
            set_row(pool, meeting_id, "waiting", Some(&body), Some(when), Some(why), None).await;
            log::warn!("CITADEL later: status {}", a.status);
            SendResult { state: "waiting".into(), message: format!("{why}. Нарада надішлеться сама пізніше"), kept_as_edited: None }
        }
        Net::Answered(a) => {
            let why = refusal_text(&a, &names);
            set_row(pool, meeting_id, "refused", None, None, Some(&why), None).await;
            log::warn!("CITADEL refused: status {} {}", a.status, a.error.as_deref().unwrap_or_default());
            SendResult { state: "refused".into(), message: why, kept_as_edited: None }
        }
    };
    if result.state == "waiting" {
        // The kept request belongs to this server and key only
        let _ = sqlx::query("UPDATE citadel_sends SET conn = ? WHERE meeting_id = ?").bind(c.id()).bind(meeting_id).execute(pool).await;
    }
    Ok(result)
}

/// A connection saved before keys were pinned (0.4.26) gets its pin from a
/// certificate macOS trusts, the first time it is used
async fn ensure_pin<R: Runtime>(app: &AppHandle<R>, c: &mut Conn) -> Result<(), String> {
    usable(c)?;
    if c.pin.is_some() || !c.url.starts_with("https://") {
        return Ok(());
    }
    ping(c, &secret()?).await?;
    save_to(&path(app)?, c)?;
    log::info!("CITADEL key pinned");
    Ok(())
}

/// Meetings waiting for another server or key than `c` are not sent there:
/// they are marked refused, to be sent again by hand
async fn refuse_others(pool: &SqlitePool, c: &Conn) {
    let _ = sqlx::query(
        "UPDATE citadel_sends SET state = 'refused', body = NULL, next_try_at = NULL,
         last_error = 'Citadel підключено до іншого сервера або з іншим ключем: нараду не надіслано. Надішліть її знову', updated_at = ?
         WHERE state = 'waiting' AND (conn IS NULL OR conn <> ?)",
    )
    .bind(now())
    .bind(c.id())
    .execute(pool)
    .await;
}

async fn external_id(pool: &SqlitePool, meeting_id: &str) -> Result<String, String> {
    if let Some(id) = sqlx::query_scalar::<_, String>("SELECT external_id FROM citadel_sends WHERE meeting_id = ?").bind(meeting_id).fetch_optional(pool).await.map_err(|e| e.to_string())? {
        return Ok(id);
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO citadel_sends (meeting_id, external_id, state, updated_at) VALUES (?, ?, 'new', ?)")
        .bind(meeting_id)
        .bind(&id)
        .bind(now())
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
    Ok(id)
}

fn emit<R: Runtime>(app: &AppHandle<R>, meeting_id: &str) {
    let _ = app.emit(CHANGED_EVENT, meeting_id.to_string());
}

async fn waiting_count(pool: &SqlitePool) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM citadel_sends WHERE state = 'waiting'").fetch_one(pool).await.unwrap_or(0)
}

/// Repeats the meetings whose time has come
async fn run_queue<R: Runtime>(app: &AppHandle<R>, pool: &SqlitePool, c: &Conn) {
    let due: Vec<(String, String, i64)> = match sqlx::query_as("SELECT meeting_id, body, tries FROM citadel_sends WHERE state = 'waiting' AND body IS NOT NULL AND (next_try_at IS NULL OR next_try_at <= ?) AND (conn IS NULL OR conn = ?)")
        .bind(now())
        .bind(c.id())
        .fetch_all(pool)
        .await
    {
        Ok(d) => d,
        Err(_) => return,
    };
    if due.is_empty() {
        return;
    }
    let mut c = c.clone();
    if let Err(e) = ensure_pin(app, &mut c).await {
        log::warn!("CITADEL queue held: {}", if e.starts_with(UNTRUSTED_PREFIX) { "untrusted certificate" } else { "no connection or pin" });
        return;
    }
    let c = &c;
    for (meeting_id, body, tries) in due {
        let _one = SENDING.lock().await;
        match deliver(pool, c, &meeting_id, body.into_bytes(), tries).await {
            Ok(r) => {
                emit(app, &meeting_id);
                if r.state == "waiting" {
                    // still no network: the next ones would fail the same way
                    break;
                }
                let _ = app.emit(QUEUE_EVENT, QueueResult { meeting_id: meeting_id.clone(), state: r.state.clone(), message: r.message.clone() });
                let (title, kind) = if r.state == "sent" {
                    ("Нараду надіслано в Citadel", crate::notifications::types::NotificationType::DocumentReady)
                } else {
                    ("Citadel не прийняв нараду", crate::notifications::types::NotificationType::ProcessingFailed)
                };
                crate::notifications::commands::notify_when_behind(app, crate::notifications::types::Notification::new(title, r.message.clone(), kind)).await;
            }
            Err(e) => {
                log::warn!("CITADEL queue: {e}");
                break;
            }
        }
    }
}

/// Meetings waiting for the network go by themselves
pub fn start_queue(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(30)).await;
        loop {
            if let (Some(c), Ok(pool)) = (load(&app), crate::speakers::commands::pool(&app)) {
                run_queue(&app, &pool, &c).await;
            }
            tokio::time::sleep(QUEUE_TICK).await;
        }
    });
}

// ===== Commands =====

fn db<R: Runtime>(app: &AppHandle<R>) -> Result<SqlitePool, String> {
    crate::speakers::commands::pool(app).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn api_citadel_status<R: Runtime>(app: AppHandle<R>) -> ConnView {
    let waiting = match db(&app) {
        Ok(p) => waiting_count(&p).await,
        Err(_) => 0,
    };
    view(load(&app).as_ref(), waiting)
}

/// Marks a certificate no authority vouches for, so the window can offer its fingerprint
pub const UNTRUSTED_PREFIX: &str = "citadel-untrusted-certificate:";

async fn ping(c: &mut Conn, secret: &str) -> Result<(), String> {
    let (net, seen) = request(c, secret, web::Method::GET, "/v1/ping", Vec::new()).await?;
    match net {
        Net::NoAnswer(why) => Err(why),
        Net::Cert(tls::Problem::Untrusted(fp)) => Err(format!("{UNTRUSTED_PREFIX}{fp}")),
        Net::Cert(tls::Problem::Changed(fp)) => {
            tls::note_changed(c, Some(&fp));
            Err("Сертифікат сервера Citadel змінився. Довіряйте новому лише після звірки відбитка з адміністратором Citadel".into())
        }
        Net::Answered(a) if a.status == 200 => {
            c.expires_at = a.expires_at.map(|e| clip(&e, 40));
            c.checked_at = Some(now());
            if c.pin.is_none() {
                c.pin = seen.filter(|s| s.trusted).map(|s| s.fingerprint);
            }
            tls::note_changed(c, None);
            Ok(())
        }
        Net::Answered(a) if a.status == 401 => Err("Citadel не прийняв ключ. Перевірте ідентифікатор і секрет, а також що годинник цього Mac точний".into()),
        Net::Answered(a) if (300..400).contains(&a.status) => Err("Citadel переадресовує запит. Вкажіть точну адресу https".into()),
        Net::Answered(a) => Err(format!("Citadel відповів кодом {}", a.status)),
    }
}

/// «Підключити»: the key is checked with Citadel before anything is kept
#[tauri::command]
pub async fn api_citadel_connect<R: Runtime>(app: AppHandle<R>, url: String, key_id: String, secret: String, trust: Option<String>) -> Result<ConnView, String> {
    let old = load(&app);
    let trust = match trust.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => Some(tls::normalise(t).ok_or("Відбиток сертифіката неправильний")?),
        None => None,
    };
    let mut c = Conn { url: check_url(&url)?, key_id: check_key_id(&key_id)?, me: old.as_ref().and_then(|o| o.me.clone()), pin: trust, ..Default::default() };
    let secret = check_secret(&secret)?;
    ping(&mut c, &secret).await?;
    if let Ok(pool) = db(&app) {
        refuse_others(&pool, &c).await;
    }
    crate::database::secrets::set_secret(SECRET_ACCOUNT, &secret)?;
    save_to(&path(&app)?, &c)?;
    log::info!("CITADEL connected");
    Ok(api_citadel_status(app).await)
}

/// «Перевірити зв’язок»
#[tauri::command]
pub async fn api_citadel_check<R: Runtime>(app: AppHandle<R>, accept: Option<String>) -> Result<ConnView, String> {
    let mut c = load(&app).ok_or("Citadel не підключено")?;
    usable(&c)?;
    // The secretary confirmed the new key Settings showed
    if let Some(fp) = accept.as_deref().and_then(tls::normalise) {
        c.pin = Some(fp);
    }
    ping(&mut c, &secret()?).await?;
    save_to(&path(&app)?, &c)?;
    Ok(api_citadel_status(app).await)
}

/// «Відключити»: the secret leaves the Keychain; meetings still waiting are not sent
#[tauri::command]
pub async fn api_citadel_disconnect<R: Runtime>(app: AppHandle<R>) -> Result<ConnView, String> {
    crate::database::secrets::delete_secret(SECRET_ACCOUNT)?;
    let p = path(&app)?;
    if p.exists() {
        fs::remove_file(&p).map_err(|e| e.to_string())?;
    }
    if let Ok(pool) = db(&app) {
        let _ = sqlx::query("UPDATE citadel_sends SET state = 'refused', body = NULL, last_error = 'Citadel відключено, нараду не надіслано', updated_at = ? WHERE state = 'waiting'")
            .bind(now())
            .execute(&pool)
            .await;
    }
    log::info!("CITADEL disconnected");
    Ok(ConnView::default())
}

/// «Ваше ім’я в Citadel»: the login that «Я» of the documents goes under
#[tauri::command]
pub async fn api_citadel_set_me<R: Runtime>(app: AppHandle<R>, me: String) -> Result<ConnView, String> {
    let mut c = load(&app).ok_or("Citadel не підключено")?;
    let me = clip(me.trim(), MAX_NAME);
    c.me = (!me.is_empty()).then_some(me);
    save_to(&path(&app)?, &c)?;
    Ok(api_citadel_status(app).await)
}

/// What would go for a meeting, for the sheet
#[tauri::command]
pub async fn api_citadel_preview<R: Runtime>(app: AppHandle<R>, meeting_id: String, blocks: Vec<Block>) -> Result<Preview, String> {
    let me = load(&app).and_then(|c| c.me);
    preview(&db(&app)?, &meeting_id, &blocks, me.as_deref()).await
}

/// «Надіслати»: the meeting as the sheet showed it goes to Citadel
#[tauri::command]
pub async fn api_citadel_send<R: Runtime>(app: AppHandle<R>, meeting_id: String, blocks: Vec<Block>) -> Result<SendResult, String> {
    let mut c = load(&app).ok_or("Citadel не підключено. Підключіть його в Налаштуваннях → Дані")?;
    ensure_pin(&app, &mut c).await?;
    let pool = db(&app)?;
    let _one = SENDING.lock().await;
    let p = preview(&pool, &meeting_id, &blocks, c.me.as_deref()).await?;
    let id = external_id(&pool, &meeting_id).await?;
    let bytes = body(&p, &id, false)?;
    let _ = sqlx::query("UPDATE citadel_sends SET people = ? WHERE meeting_id = ?").bind(p.people.len() as i64).bind(&meeting_id).execute(&pool).await;
    let r = deliver(&pool, &c, &meeting_id, bytes, 0).await;
    emit(&app, &meeting_id);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_follows_the_documented_string() {
        // HMAC-SHA256("secret", "1700000000\nn-1\nPOST\n/v1/meetings\n<sha256 of {}>")
        let body = b"{}";
        let expected_msg = format!("1700000000\nn-1\nPOST\n/v1/meetings\n{}", hex(&Sha256::digest(body)));
        let mut mac = Hmac::<Sha256>::new_from_slice(b"secret").unwrap();
        mac.update(expected_msg.as_bytes());
        let expected = format!("sha256={}", hex(&mac.finalize().into_bytes()));
        assert_eq!(signature("secret", "1700000000", "n-1", "POST", "/v1/meetings", body), expected);
        // no trailing newline, and the body is hashed, not included
        assert!(!expected_msg.ends_with('\n'));
        assert!(!expected_msg.contains("{}"));
    }

    #[test]
    fn signature_matches_known_values() {
        // computed independently with Python's hmac + hashlib, as in the API's own example
        assert_eq!(signature("k", "1", "n", "GET", "/v1/ping", b""), "sha256=c4c7b6faa2ec3d83e4a9c0f6d9cd939642aa4991e2e3ca5d691c0c4696fc769e");
        assert_eq!(
            signature("topsecret", "1700000000", "abc", "POST", "/v1/meetings", br#"{"a":1}"#),
            "sha256=8a657e4bb8ed0bb9c01476109ca33b73735d40bc2b22f32b3111f1da440b8f38"
        );
    }

    #[test]
    fn addresses_are_https() {
        assert_eq!(check_url("http://api.example.com/").unwrap(), "https://api.example.com");
        assert_eq!(check_url("api.example.com").unwrap(), "https://api.example.com");
        assert_eq!(check_url("https://example.com/citadel/").unwrap(), "https://example.com/citadel");
        assert!(check_url("https://u:p@example.com").is_err());
        assert!(check_url("https://example.com/?a=1").is_err());
        assert!(check_url("ftp://example.com").is_err());
        assert_eq!(check_url("https://example.com/api/v1").unwrap(), "https://example.com/api");
        // Local network: http kept only in a test copy (`citadel-http`), the API path dropped
        let lan = |u: &str| if HTTP_ALLOWED { u.to_string() } else { u.replacen("http://", "https://", 1) };
        assert_eq!(check_url("http://192.168.1.20:8080/v1/meetings").unwrap(), lan("http://192.168.1.20:8080"));
        assert_eq!(check_url("http://10.0.0.5/v1/ping").unwrap(), lan("http://10.0.0.5"));
        assert_eq!(check_url("http://citadel.local:8000/").unwrap(), lan("http://citadel.local:8000"));
        assert_eq!(check_url("http://localhost:8000").unwrap(), lan("http://localhost:8000"));
        // A public address never stays on http
        assert_eq!(check_url("http://8.8.8.8:8010/v1/meetings").unwrap(), "https://8.8.8.8:8010");
    }

    #[test]
    fn a_saved_http_connection_is_refused_by_a_release_build() {
        let c = Conn { url: "http://192.168.1.20:8010".into(), key_id: "k".into(), ..Default::default() };
        assert_eq!(usable(&c).is_ok(), HTTP_ALLOWED);
        assert_eq!(view(Some(&c), 0).http_refused, !HTTP_ALLOWED);
        let c = Conn { url: "https://citadel.example.com".into(), key_id: "k".into(), ..Default::default() };
        assert!(usable(&c).is_ok());
    }

    #[test]
    fn only_the_pinned_key_is_accepted() {
        let a = "AA:".repeat(31) + "AA";
        let b = "BB:".repeat(31) + "BB";
        // Nothing pinned: a certificate macOS trusts passes, another is refused with its fingerprint
        assert_eq!(tls::decide(None, &a, true), Ok(()));
        assert_eq!(tls::decide(None, &a, false), Err(tls::Problem::Untrusted(a.clone())));
        // Pinned: only that key, trusted by macOS or not
        assert_eq!(tls::decide(Some(&a), &a, false), Ok(()));
        assert_eq!(tls::decide(Some(&a), &b, true), Err(tls::Problem::Changed(b.clone())));
    }

    #[test]
    fn fingerprints_are_read_in_any_spelling() {
        let canon = "0A:".repeat(31) + "0A";
        assert_eq!(tls::normalise(&"0a".repeat(32)).as_deref(), Some(canon.as_str()));
        assert_eq!(tls::normalise(&canon.to_lowercase().replace(':', " ")).as_deref(), Some(canon.as_str()));
        assert_eq!(tls::normalise("0A:0B"), None);
        assert_eq!(tls::normalise(&"zz".repeat(32)), None);
    }

    #[test]
    fn a_waiting_meeting_belongs_to_its_server_and_key() {
        let a = Conn { url: "https://a.example.com".into(), key_id: "k1".into(), ..Default::default() };
        let b = Conn { url: "https://a.example.com".into(), key_id: "k2".into(), ..Default::default() };
        assert_ne!(a.id(), b.id());
        // The pin and the name are not part of it
        let a2 = Conn { pin: Some("x".into()), me: Some("Олена".into()), ..a.clone() };
        assert_eq!(a.id(), a2.id());
    }

    #[test]
    fn a_changed_key_is_shown_for_its_connection_only() {
        let c = Conn { url: "https://changed.example.com".into(), key_id: "k".into(), pin: Some("P".into()), ..Default::default() };
        let other = Conn { url: "https://other.example.com".into(), ..c.clone() };
        tls::note_changed(&c, Some("N"));
        assert_eq!(view(Some(&c), 0).cert_changed.as_deref(), Some("N"));
        assert_eq!(view(Some(&other), 0).cert_changed, None);
        tls::note_changed(&c, None);
        assert_eq!(view(Some(&c), 0).cert_changed, None);
    }

    #[test]
    fn length_as_citadel_counts() {
        assert_eq!(citadel_len("абв"), 3);
        assert_eq!(citadel_len("a\nb"), 8);
        assert_eq!(citadel_len("<&>"), 13);
    }

    fn block(name: &str, text: &str) -> Block {
        Block { name: name.into(), text: text.into() }
    }

    #[test]
    fn people_in_document_order_unnamed_left_out() {
        let blocks = vec![block("Олена", "– Перше."), block("Спікер 2", "– Хтось."), block("Я", "– Моє."), block("Олена", "– Друге."), block("Коваль?", "– Не певно."), block("Порожній", "  ")];
        let (people, skipped) = people_of(&blocks, None);
        assert_eq!(people.iter().map(|p| (p.speaker.as_str(), p.text.as_str())).collect::<Vec<_>>(), vec![("Олена", "– Перше.\n– Друге."), ("Я", "– Моє.")]);
        assert!(people[1].problem.as_deref().unwrap().contains("ім’я в Citadel"));
        let (people, _) = people_of(&blocks, Some("Марко"));
        assert_eq!(people[1].speaker, "Марко");
        assert_eq!(people[1].problem, None);
        assert_eq!(skipped, vec!["Спікер 2".to_string(), "Коваль?".to_string()]);
    }

    fn preview_of(people: Vec<PersonView>) -> Preview {
        Preview {
            title: "Нарада".into(),
            started_at: "2026-12-14T18:00:00+02:00".into(),
            ended_at: "2026-12-14T18:45:00+02:00".into(),
            link: None,
            problems: meeting_problems(&people),
            people,
            skipped: vec![],
            sent: None,
        }
    }

    #[test]
    fn body_has_the_documented_fields() {
        let (people, _) = people_of(&[block("Олена", "– Зроблено.")], None);
        let p = preview_of(people);
        let b = body(&p, "0b9e6c1e-5f0a-4c55-9a3e-2d1f7c8b4a60", false).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["external_id"], "0b9e6c1e-5f0a-4c55-9a3e-2d1f7c8b4a60");
        assert_eq!(v["title"], "Нарада");
        assert_eq!(v["started_at"], "2026-12-14T18:00:00+02:00");
        assert_eq!(v["people"][0]["full_name"], "Олена");
        assert_eq!(v["people"][0]["username"], "Олена");
        assert_eq!(v["people"][0]["text"], "– Зроблено.");
        assert!(v["people"][0].get("email").is_none());
        assert!(v.get("dry_run").is_none());
        assert!(v.get("link").is_none());
        let mut with = preview_of(p.people.clone());
        with.link = Some("https://meet.google.com/abc-defg-hij".into());
        let w: serde_json::Value = serde_json::from_slice(&body(&with, "x", false).unwrap()).unwrap();
        assert_eq!(w["link"], "https://meet.google.com/abc-defg-hij");
        let dry: serde_json::Value = serde_json::from_slice(&body(&p, "x", true).unwrap()).unwrap();
        assert_eq!(dry["dry_run"], true);
    }

    #[test]
    fn nothing_goes_without_people() {
        let e = body(&preview_of(vec![]), "x", false).unwrap_err();
        assert!(e.contains("документі"), "{e}");
    }

    #[test]
    fn too_long_text_is_named() {
        let (people, _) = people_of(&[block("Олена", &"а".repeat(MAX_TEXT + 1))], None);
        assert!(people[0].problem.as_deref().unwrap().contains("задовгий"));
        assert!(body(&preview_of(people), "x", false).unwrap_err().contains("Олена"));
    }

    #[test]
    fn refusal_names_the_person() {
        let a = Answer { status: 400, error: Some("not_an_email".into()), field: Some("people[1].email".into()), ..Default::default() };
        let t = refusal_text(&a, &["Петренко Олег".into(), "Коваль Ірина".into()]);
        assert!(t.contains("Email (Коваль Ірина)") && t.contains("неправильний email"), "{t}");
        let a = Answer { status: 409, error: Some("sent_from_another_computer".into()), ..Default::default() };
        assert!(refusal_text(&a, &[]).contains("іншого комп’ютера"));
    }

    #[test]
    fn what_is_repeated() {
        assert!(repeatable(429) && repeatable(500) && repeatable(503));
        assert!(!repeatable(400) && !repeatable(401) && !repeatable(409) && !repeatable(410) && !repeatable(413));
    }

    #[test]
    fn retry_after_is_followed() {
        let at = parse_time(&next_try(0, Some(120))).unwrap();
        let d = at - chrono::Utc::now();
        assert!(d > chrono::Duration::seconds(100) && d <= chrono::Duration::seconds(121));
    }

    /// A real TLS handshake against a local self-signed server (openssl s_server):
    /// refused without a pin, accepted with its pin, refused with another pin.
    /// Needs the openssl tool, so it runs on request: cargo test --lib citadel -- --ignored
    #[tokio::test]
    #[ignore]
    async fn a_self_signed_server_is_accepted_only_by_its_pin() {
        use std::process::{Command, Stdio};
        let dir = tempfile::tempdir().unwrap();
        let (key, cert) = (dir.path().join("k.pem"), dir.path().join("c.pem"));
        let ok = Command::new("openssl")
            .args(["req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-days", "2", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost"])
            .arg("-keyout").arg(&key).arg("-out").arg(&cert)
            .stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
        assert!(ok.success());
        // The same fingerprint as `openssl x509 -pubkey | openssl pkey -pubin -outform der | openssl dgst -sha256`
        let pem = std::fs::read(&cert).unwrap();
        let der: rustls::pki_types::CertificateDer<'static> = rustls::pki_types::pem::PemObject::from_pem_slice(&pem).unwrap();
        let fp = tls::fingerprint(&der).unwrap();
        let spki = Command::new("sh")
            .arg("-c")
            .arg(format!("openssl x509 -in '{}' -pubkey -noout | openssl pkey -pubin -outform der | openssl dgst -sha256 -r", cert.display()))
            .output().unwrap();
        let hexed = String::from_utf8_lossy(&spki.stdout).split_whitespace().next().unwrap().to_string();
        assert_eq!(tls::normalise(&hexed).unwrap(), fp);

        let port = 47000 + (std::process::id() % 1000) as u16;
        let mut server = Command::new("openssl")
            .args(["s_server", "-quiet", "-www", "-accept"]).arg(port.to_string())
            .arg("-key").arg(&key).arg("-cert").arg(&cert)
            .stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        tokio::time::sleep(Duration::from_millis(800)).await;
        let url = format!("https://localhost:{port}/");
        let get = |pin: Option<String>| {
            let url = url.clone();
            async move {
                let check = tls::Check::new(pin);
                let c = web::Client::builder().no_proxy().tls_backend_preconfigured(check.config().unwrap()).build().unwrap();
                let r = c.get(&url).send().await.map(|r| r.status().as_u16());
                (r, check.problem(), check.seen())
            }
        };
        let (r, problem, seen) = get(None).await;
        let (r2, problem2, _) = get(Some(fp.clone())).await;
        let other = tls::normalise(&"ab".repeat(32)).unwrap();
        let (r3, problem3, _) = get(Some(other)).await;
        let _ = server.kill();
        assert!(r.is_err());
        assert_eq!(problem, Some(tls::Problem::Untrusted(fp.clone())));
        assert_eq!(seen.map(|s| (s.fingerprint, s.trusted)), Some((fp.clone(), false)));
        assert_eq!(r2.ok(), Some(200));
        assert_eq!(problem2, None);
        assert!(r3.is_err());
        assert_eq!(problem3, Some(tls::Problem::Changed(fp)));
    }
}
