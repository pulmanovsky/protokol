//! The call in the Meet window as the app sees it while it goes on.
//!
//! Each 2 s report from the page says whether a call is on, how many
//! participant tiles there are and who is lit as speaking. From that:
//! - the recording view shows «Google Meet · учасників: N · говорить: …»
//!   (`meet-live` event to the main window);
//! - a call that starts while nothing is recorded offers «Почати запис», and a
//!   call that ends while recording offers «Завершити запис» (Settings →
//!   Google Meet). Nothing starts or stops by itself. The offer shows where
//!   the person is: under the Meet window's toolbar while that window is in
//!   front, as a dialog in the main window, otherwise in the floating island;
//! - the secretary's microphone follows Meet's own microphone button: off in
//!   Meet, the recording leaves the microphone out (silence, as with
//!   «Вимкнути мікрофон» in Protokol); on in Meet, it is recorded again from
//!   that moment. A recording started while the button is off starts with the
//!   microphone left out. It works the other way too: Protokol's microphone
//!   button (toolbar, island, main window, ⇧⌘M) presses Meet's. Settings →
//!   Google Meet can turn this off.
//!
//! The page itself cannot start, stop or read anything: it only sends reports
//! and the state of its microphone button.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use once_cell::sync::Lazy;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Listener, Manager, Runtime};

use super::{MEET_LABEL, PAGE_LABEL};
/// Reports in a row (2 s each) before a call counts as started or ended
const CALL_REPORTS: u8 = 2;

/// An offer to start or end the recording
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Prompt {
    /// "start" or "stop"; "browser" (a browser uses the microphone, most
    /// likely for a Google Meet call: open it in Protokol's window?) or
    /// "hint" (close it in the browser)
    pub kind: String,
    /// The meeting's title: the calendar event the window was opened for, or
    /// the recording's name
    pub title: Option<String>,
    /// Where the meeting is: "meet" (a call in Protokol's Meet window), "call"
    /// (a call link opened in its own app, such as Zoom), "calendar" (the
    /// calendar event's time is over) or "browser" (a call in a web browser)
    pub source: String,
    /// The service of a "call" («Zoom», «Microsoft Teams»), the browser of a
    /// "browser" offer or "hint" («Chrome»)
    pub service: Option<String>,
    /// The meeting's link when a "browser" offer knows it (Google Meet for sure)
    pub link: Option<String>,
}

/// What the recording view shows about the Meet window
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetLive {
    pub open: bool,
    /// The calendar event the window was opened for
    pub title: Option<String>,
    /// The page hears the call (Meet plays sound only after a click in it)
    pub audio_ok: bool,
    pub in_call: bool,
    pub participants: u32,
    pub speaking: Vec<String>,
    /// Meet's microphone button: true off, false on, None not on the page
    pub meet_mic: Option<bool>,
    /// Meet's camera button: true off, false on, None not on the page
    pub meet_cam: Option<bool>,
}

/// The reply to each report: what the pill in the page shows
#[derive(Clone, Debug, Serialize)]
pub struct PageState {
    /// "off", "on" or "paused"
    pub rec: &'static str,
    /// Seconds recorded, pauses left out
    pub elapsed: f64,
    /// The recording leaves the microphone out
    #[serde(rename = "micOff")]
    pub mic_off: bool,
}

#[derive(Default)]
struct Live {
    shown: MeetLive,
    /// Reports in a row that disagree with `shown.in_call`
    flips: u8,
    /// The calendar event the window was opened for
    title: Option<String>,
    /// «Почати запис» already offered for this call
    start_offered: bool,
    prompt: Option<Prompt>,
}

static LIVE: Lazy<Mutex<Live>> = Lazy::new(|| Mutex::new(Live::default()));
/// «Записувати мікрофон, лише коли він увімкнений у Google Meet», as last read
static MIC_SYNC: AtomicBool = AtomicBool::new(true);
/// The end of the calendar event of a call opened in its own app, until its
/// offer is answered
static CALL_END: Lazy<Mutex<Option<DateTime<Utc>>>> = Lazy::new(|| Mutex::new(None));
/// Counts the waits for a calendar event's end: a newer wait or the end of
/// the recording makes the older ones void
static END_WATCH: AtomicU64 = AtomicU64::new(0);

enum Change {
    Started,
    Ended,
}

/// Follows the recording, to take back an offer that no longer fits. Call once from `setup`.
pub fn init<R: Runtime>(app: &AppHandle<R>) {
    let handle = app.clone();
    app.listen("recording-started", move |_| {
        // The windows show the microphone and the call as this recording has
        // them. A recording starts with both on (the microphone off only when
        // it is off in Meet), whatever the recording before it ended with:
        // a window that still showed «Мікрофон вимкнено» from that recording
        // would say the voice is not recorded while it is
        let _ = handle.emit("mic-mute-changed", serde_json::json!({ "muted": crate::audio::live_levels::is_mic_muted(), "at": 0.0 }));
        let _ = handle.emit("call-mute-changed", serde_json::json!({ "muted": crate::audio::live_levels::is_call_muted() }));
        dismiss(&handle, Some("start"), "a recording started");
    });
    let handle = app.clone();
    app.listen("recording-stopped", move |_| {
        END_WATCH.fetch_add(1, Ordering::SeqCst);
        dismiss(&handle, Some("stop"), "the recording stopped");
    });
}

/// The window opened (or was asked for again with a calendar event)
pub fn on_opened(title: Option<String>, fresh: bool) {
    {
        let mut l = LIVE.lock().unwrap();
        if fresh {
            let prompt = l.prompt.take();
            *l = Live { prompt, ..Default::default() };
            l.shown.open = true;
        }
        if title.is_some() {
            l.title = title;
        }
    }
}

/// A meeting was chosen in the window (a link, a code, a new meeting) or the
/// window went back to its start screen: the name a recording started from
/// the window gets is this meeting's calendar event, or none
pub fn set_title<R: Runtime>(app: &AppHandle<R>, title: Option<String>) {
    let title = title.filter(|t| !t.trim().is_empty());
    let changed = {
        let mut l = LIVE.lock().unwrap();
        let changed = l.title != title;
        l.title = title;
        changed
    };
    if changed {
        emit_live(app);
    }
}

/// The window closed: a call in it has ended
pub async fn on_closed<R: Runtime>(app: &AppHandle<R>) {
    let was_in_call = {
        let mut l = LIVE.lock().unwrap();
        let was = l.shown.in_call;
        l.shown = MeetLive::default();
        l.flips = 0;
        l.start_offered = false;
        was
    };
    emit_live(app);
    if was_in_call {
        call_ended(app).await;
    }
}

/// One report from the page
pub async fn on_report<R: Runtime>(app: &AppHandle<R>, report: &serde_json::Value) -> PageState {
    let in_call = report.get("inCall").and_then(|v| v.as_bool()).unwrap_or(false);
    let participants = report.get("participants").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let audio_ok = report.get("ctx").and_then(|c| c.get("state")).and_then(|s| s.as_str()) == Some("running");
    let names: Vec<&str> = report
        .get("names")
        .and_then(|n| n.as_array())
        .map(|a| a.iter().map(|v| v.as_str().unwrap_or("")).collect())
        .unwrap_or_default();
    // Who is lit in the last 100 ms frame of the report
    let speaking: Vec<String> = report
        .get("lit")
        .and_then(|f| f.as_array())
        .and_then(|frames| frames.last())
        .and_then(|f| f.as_array())
        .map(|lit| {
            lit.iter()
                .filter_map(|i| i.as_u64())
                .filter_map(|i| names.get(i as usize).filter(|n| !n.is_empty()).map(|n| n.to_string()))
                .collect()
        })
        .unwrap_or_default();

    let change = {
        let mut l = LIVE.lock().unwrap();
        l.shown.open = true;
        l.shown.audio_ok = audio_ok;
        l.shown.meet_cam = report.get("cam").and_then(|v| v.as_bool());
        l.shown.participants = if in_call { participants } else { 0 };
        l.shown.speaking = if in_call { speaking } else { Vec::new() };
        if in_call == l.shown.in_call {
            l.flips = 0;
            None
        } else {
            l.flips += 1;
            if l.flips < CALL_REPORTS {
                None
            } else {
                l.flips = 0;
                l.shown.in_call = in_call;
                if in_call {
                    Some(Change::Started)
                } else {
                    l.start_offered = false;
                    Some(Change::Ended)
                }
            }
        }
    };
    emit_live(app);
    match change {
        Some(Change::Started) => call_started(app).await,
        Some(Change::Ended) => call_ended(app).await,
        None => {}
    }
    page_state()
}

/// What the pill shows about the recording
pub fn page_state() -> PageState {
    let mic_off = crate::audio::live_levels::is_mic_muted();
    match crate::audio::recording_commands::recording_glance() {
        None => PageState { rec: "off", elapsed: 0.0, mic_off: false },
        Some((true, secs, _)) => PageState { rec: "paused", elapsed: secs, mic_off },
        Some((false, secs, _)) => PageState { rec: "on", elapsed: secs, mic_off },
    }
}

/// Meet's microphone button changed. While recording, the secretary's
/// microphone follows it at once. Only a change acts, so a microphone turned
/// on or off by hand in Protokol stays so until the button changes again.
pub async fn on_meet_mic<R: Runtime>(app: &AppHandle<R>, muted: Option<bool>) {
    let changed = {
        let mut l = LIVE.lock().unwrap();
        let changed = l.shown.meet_mic != muted;
        l.shown.meet_mic = muted;
        changed
    };
    if !changed {
        return;
    }
    emit_live(app);
    let Some(muted) = muted else { return };
    let sync = match super::pool(app) {
        Some(pool) => super::flag_on(&pool, super::MIC_SYNC).await,
        None => MIC_SYNC.load(Ordering::SeqCst),
    };
    MIC_SYNC.store(sync, Ordering::SeqCst);
    if !sync || crate::audio::recording_commands::recording_glance().is_none() {
        return;
    }
    log::info!("Meet: microphone {} in Meet, the recording follows", if muted { "off" } else { "on" });
    crate::audio::recording_commands::apply_mic_muted(app, muted);
}

/// Protokol's own microphone button was pressed: Meet's button is pressed to
/// match, so the call hears the secretary exactly while the recording does.
/// False when Meet's microphone is not followed (switch off, no window, no
/// button on the page).
pub fn press_meet_mic<R: Runtime>(app: &AppHandle<R>, muted: bool) -> bool {
    let known = LIVE.lock().unwrap().shown.meet_mic.is_some();
    if !known || !MIC_SYNC.load(Ordering::SeqCst) {
        return false;
    }
    let Some(page) = app.get_webview(PAGE_LABEL) else { return false };
    page.eval(format!("window.__protokolSetMic && window.__protokolSetMic({muted})")).is_ok()
}

/// The camera button in Protokol's toolbar: presses Meet's own camera button
#[tauri::command]
pub fn meet_set_camera<R: Runtime>(app: AppHandle<R>, off: bool) -> Result<(), String> {
    let page = app.get_webview(PAGE_LABEL).ok_or("Вікно Google Meet закрито")?;
    page.eval(format!("window.__protokolSetCam && window.__protokolSetCam({off})")).map_err(|e| e.to_string())
}

/// Settings → Google Meet changed the switch
pub fn set_mic_sync(on: bool) {
    MIC_SYNC.store(on, Ordering::SeqCst);
}

/// Whether a recording that starts now leaves the microphone out: Meet's
/// microphone is off in the open window
pub fn mic_muted_at_start() -> bool {
    let l = LIVE.lock().unwrap();
    MIC_SYNC.load(Ordering::SeqCst) && l.shown.open && l.shown.meet_mic == Some(true)
}

/// The Meet window as the recording view, the toolbar and the island show it
pub fn current() -> MeetLive {
    let l = LIVE.lock().unwrap();
    MeetLive { title: l.title.clone(), ..l.shown.clone() }
}

fn emit_live<R: Runtime>(app: &AppHandle<R>) {
    let _ = app.emit("meet-live", current());
}

async fn call_started<R: Runtime>(app: &AppHandle<R>) {
    log::info!("Meet: the call started");
    if crate::audio::recording_commands::recording_glance().is_some() {
        return;
    }
    let Some(pool) = super::pool(app) else { return };
    if !super::flag_on(&pool, super::REMIND_START).await {
        return;
    }
    let title = {
        let mut l = LIVE.lock().unwrap();
        if l.start_offered {
            return;
        }
        l.start_offered = true;
        l.title.clone()
    };
    show(app, Prompt { kind: "start".into(), title, source: "meet".into(), service: None, link: None });
}

async fn call_ended<R: Runtime>(app: &AppHandle<R>) {
    log::info!("Meet: the call ended");
    dismiss(app, Some("start"), "the call ended");
    let Some((_, _, name)) = crate::audio::recording_commands::recording_glance() else { return };
    let Some(pool) = super::pool(app) else { return };
    if !super::flag_on(&pool, super::OFFER_STOP).await {
        return;
    }
    show(app, Prompt { kind: "stop".into(), title: name.filter(|n| !n.trim().is_empty()), source: "meet".into(), service: None, link: None });
}

fn show<R: Runtime>(app: &AppHandle<R>, prompt: Prompt) {
    log::info!(
        "MEET-PROMPT {} ({}{}) shown{}",
        prompt.kind,
        prompt.source,
        prompt.service.as_deref().map(|s| format!(", {s}")).unwrap_or_default(),
        if prompt.link.is_some() { ", meeting link known" } else { "" }
    );
    super::new_pop();
    LIVE.lock().unwrap().prompt = Some(prompt.clone());
    let _ = app.emit("meet-prompt", Some(prompt));
    place(app);
}

/// Takes the offer back (only one of `kind`, when given); `why` goes to the journal
fn dismiss<R: Runtime>(app: &AppHandle<R>, kind: Option<&str>, why: &str) {
    let taken = {
        let mut l = LIVE.lock().unwrap();
        match &l.prompt {
            Some(p) if kind.map_or(true, |k| p.kind == k) => l.prompt.take(),
            _ => None,
        }
    };
    if let Some(p) = taken {
        log::info!("MEET-PROMPT {} ({}) withdrawn: {why}", p.kind, p.source);
        let _ = app.emit("meet-prompt", None::<Prompt>);
        place(app);
    }
}

/// A browser uses the microphone (browser_call.rs), most likely for a Google
/// Meet call: the offer to open the meeting in Protokol's window. Not over
/// another offer. True when shown.
pub fn show_browser<R: Runtime>(app: &AppHandle<R>, browser: &str, link: Option<String>) -> bool {
    if LIVE.lock().unwrap().prompt.is_some() {
        return false;
    }
    show(app, Prompt { kind: "browser".into(), title: None, source: "browser".into(), service: Some(browser.to_string()), link });
    true
}

/// The browser's call is over: its offer goes
pub fn dismiss_browser<R: Runtime>(app: &AppHandle<R>) {
    dismiss(app, Some("browser"), "the browser left the microphone 30 s ago");
}

/// The browser left the microphone: the reminder to close the call there goes
pub fn dismiss_hint<R: Runtime>(app: &AppHandle<R>) {
    dismiss(app, Some("hint"), "the browser left the microphone");
}

/// A call is on in Protokol's Meet window
pub fn in_call() -> bool {
    LIVE.lock().unwrap().shown.in_call
}

/// «Відкрити в Протоколі» for a call open in a browser: the same meeting in
/// the Meet window, with a reminder to close it in the browser (else the
/// person is in it twice and its sound comes back). Without the meeting's
/// link it is read from the browser's tabs (macOS asks once whether
/// Protokol may control the browser); failing that, the main window asks
/// for it.
async fn open_from_browser<R: Runtime>(app: &AppHandle<R>, browser: Option<String>, link: Option<url::Url>) -> Result<(), String> {
    let named = browser.filter(|b| !b.trim().is_empty());
    let link = match (link, named.clone()) {
        (Some(link), _) => Some(link),
        (None, Some(name)) => tauri::async_runtime::spawn_blocking(move || crate::browser_call::meet_tab_link(&name))
            .await
            .ok()
            .flatten()
            .and_then(|l| super::links::meet_link(&l)),
        (None, None) => None,
    };
    let browser = named.unwrap_or_else(|| "браузері".to_string());
    match link {
        Some(link) => {
            log::info!("Meet: a call open in {browser} opens in Protokol's window");
            super::open(app, Some(link.as_str()), None)?;
            // Only while the browser still has the call
            if crate::browser_call::detect().is_some() {
                show(app, Prompt { kind: "hint".into(), title: None, source: "meet".into(), service: Some(browser), link: None });
            }
        }
        None => {
            if let Some(main) = app.get_webview_window("main") {
                let _ = main.unminimize();
                let _ = main.show();
                let _ = main.set_focus();
            }
            let _ = app.emit_to("main", "browser-call-paste", serde_json::json!({ "browser": browser }));
        }
    }
    Ok(())
}

/// «Відкрити в Протоколі» from the question before a recording, or a link
/// (or code) pasted for a call open in a browser: as from the offer. A
/// given `link` that is not a Google Meet one is refused.
#[tauri::command]
pub async fn meet_open_from_browser<R: Runtime>(app: AppHandle<R>, browser: Option<String>, link: Option<String>) -> Result<(), String> {
    let link = match link.as_deref().map(str::trim).filter(|l| !l.is_empty()) {
        None => None,
        Some(code) if super::links::is_meeting_code(code) => super::links::meet_link(&format!("meet.google.com/{}", code.to_ascii_lowercase())),
        Some(text) => Some(
            super::links::meet_link(text)
                .filter(|u| u.path() != "/")
                .ok_or_else(|| "Потрібне посилання на нараду Google Meet або її код".to_string())?,
        ),
    };
    dismiss(&app, Some("browser"), "opened from the question before a recording or a pasted link");
    open_from_browser(&app, browser, link).await
}

/// The offer currently shown, if any (for the surfaces when they load)
pub fn prompt() -> Option<Prompt> {
    LIVE.lock().unwrap().prompt.clone()
}

/// The main window came forward or went back
pub fn on_main_focus<R: Runtime>(app: &AppHandle<R>) {
    place(app);
}

/// The Meet window came forward or went back
pub fn on_meet_focus<R: Runtime>(app: &AppHandle<R>) {
    place(app);
}

/// Where the offer shows: under the Meet window's toolbar while that window
/// is the last of Protokol's windows in front; otherwise the main window has
/// it as a dialog; the floating island shows it while the person is outside
/// Protokol (island.rs decides)
fn place<R: Runtime>(app: &AppHandle<R>) {
    let (has, meet) = {
        let l = LIVE.lock().unwrap();
        (l.prompt.is_some(), l.prompt.as_ref().map_or(false, |p| p.source == "meet"))
    };
    // Only a call in the Meet window has its offer under that window's toolbar
    super::show_pop(app, meet && crate::island::meet_is_last_in_front(app));
    crate::island::set_prompt(app, has);
}

/// «Почати запис» from the toolbar or an offer: the main window starts it the
/// same way as from the calendar reminder, named after the calendar event.
/// No window is brought forward: the person stays in the call.
fn start_recording<R: Runtime>(app: &AppHandle<R>) {
    let title = LIVE.lock().unwrap().title.clone();
    start_titled(app, title);
}

fn start_titled<R: Runtime>(app: &AppHandle<R>, title: Option<String>) {
    if crate::audio::recording_commands::recording_glance().is_some() {
        return;
    }
    let _ = app.emit_to("main", "meet-start-recording", serde_json::json!({ "title": title }));
}

fn parse_end(at: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(at).ok().map(|d| d.with_timezone(&Utc))
}

/// A call link was opened in its own app (Zoom, Teams): the same offer to
/// start the recording as for a call in the Meet window. Nothing is recorded
/// unless «Почати запис» is pressed. `ends_at` (the calendar event's end,
/// RFC 3339) brings the offer to end that recording at that time.
#[tauri::command]
pub fn call_opened<R: Runtime>(app: AppHandle<R>, title: Option<String>, service: Option<String>, ends_at: Option<String>) {
    if crate::audio::recording_commands::recording_glance().is_some() {
        return;
    }
    *CALL_END.lock().unwrap() = ends_at.as_deref().and_then(parse_end);
    let title = title.filter(|t| !t.trim().is_empty());
    show(&app, Prompt { kind: "start".into(), title, source: "call".into(), service, link: None });
}

/// A recording started by hand for a calendar event: once the event's time is
/// over, the offer to end it. It never ends by itself.
#[tauri::command]
pub fn call_watch_end<R: Runtime>(app: AppHandle<R>, title: Option<String>, ends_at: String) {
    if let Some(end) = parse_end(&ends_at) {
        watch_end(&app, title.filter(|t| !t.trim().is_empty()), end);
    }
}

/// Waits for `end` by the wall clock (a Mac asleep through it offers on
/// waking), then offers to end the recording if it is still the same one
fn watch_end<R: Runtime>(app: &AppHandle<R>, title: Option<String>, end: DateTime<Utc>) {
    if end <= Utc::now() {
        return;
    }
    let turn = END_WATCH.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            if END_WATCH.load(Ordering::SeqCst) != turn {
                return;
            }
            let left = (end - Utc::now()).num_milliseconds();
            if left <= 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(left.min(30_000) as u64)).await;
        }
        let Some((_, _, name)) = crate::audio::recording_commands::recording_glance() else { return };
        let name = name.filter(|n| !n.trim().is_empty());
        // Another recording than the one started for this event
        if let (Some(t), Some(n)) = (&title, &name) {
            if t.trim() != n.trim() {
                return;
            }
        }
        // A call in the Meet window offers by itself when it ends
        if LIVE.lock().unwrap().shown.in_call {
            return;
        }
        log::info!("Calendar: the meeting's time is over, offering to end the recording");
        show(&app, Prompt { kind: "stop".into(), title: name.or(title), source: "calendar".into(), service: None, link: None });
    });
}

/// The toolbar's «Почати запис»
#[tauri::command]
pub fn meet_start_recording<R: Runtime>(app: AppHandle<R>) {
    dismiss(&app, Some("start"), "«Почати запис» on the Meet toolbar");
    start_recording(&app);
}

/// The offer for the surfaces when they load
#[tauri::command]
pub fn meet_prompt_current() -> Option<Prompt> {
    prompt()
}

/// An answer to the offer: "start", "stop" or "open" (a call in a browser) act, anything else closes it
#[tauri::command]
pub async fn meet_prompt_answer<R: Runtime>(app: AppHandle<R>, answer: String) -> Result<(), String> {
    let Some(prompt) = LIVE.lock().unwrap().prompt.take() else { return Ok(()) };
    log::info!("MEET-PROMPT {} ({}) answered: {}", prompt.kind, prompt.source, answer.chars().filter(|c| c.is_ascii_alphanumeric()).take(12).collect::<String>());
    let _ = app.emit("meet-prompt", None::<Prompt>);
    place(&app);
    let end = if prompt.source == "call" { CALL_END.lock().unwrap().take() } else { None };
    match (prompt.kind.as_str(), answer.as_str()) {
        ("start", "start") if prompt.source == "call" => {
            start_titled(&app, prompt.title.clone());
            if let Some(end) = end {
                watch_end(&app, prompt.title.clone(), end);
            }
        }
        ("start", "start") => start_recording(&app),
        ("stop", "stop") => {
            if crate::audio::recording_commands::recording_glance().is_some() {
                crate::tray::handle_menu_event(&app, "stop_recording");
            }
        }
        ("stop", "no") if prompt.source == "meet" => continue_after_call(&app),
        ("browser", "open") => {
            let link = prompt.link.as_deref().and_then(super::links::meet_link);
            if let Err(e) = open_from_browser(&app, prompt.service.clone(), link).await {
                log::warn!("Meet: could not open the call from the browser: {e}");
            }
        }
        _ => {}
    }
    Ok(())
}

/// «Продовжити запис» after the call ended: the recording goes on in the
/// room, so a microphone that followed Meet's button (off when the call
/// ended) is turned back on. Meet's button is gone, nothing else follows it.
fn continue_after_call<R: Runtime>(app: &AppHandle<R>) {
    if !MIC_SYNC.load(Ordering::SeqCst) || crate::audio::recording_commands::recording_glance().is_none() {
        return;
    }
    let in_call = LIVE.lock().unwrap().shown.in_call;
    if in_call {
        return;
    }
    log::info!("Meet: the call ended and the recording goes on, the microphone is on");
    crate::audio::recording_commands::apply_mic_muted(app, false);
}

/// The Meet window for the recording view (when it loads)
#[tauri::command]
pub fn get_meet_live() -> MeetLive {
    current()
}

/// «Показати нараду»: brings the Meet window forward
#[tauri::command]
pub fn meet_show<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    let w = app.get_window(MEET_LABEL).ok_or("Вікно Google Meet закрито")?;
    let _ = w.unminimize();
    w.show().map_err(|e| e.to_string())?;
    w.set_focus().map_err(|e| e.to_string())
}
