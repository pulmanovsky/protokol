//! Which microphone a recording takes, and keeping one for as long as it runs.
//!
//! A microphone never decides whether a recording starts. The chosen one is
//! opened first; when it does not answer, the one macOS uses, then the others
//! that are plugged in. When none answers, the rest of the sound is recorded
//! and the search goes on. When the chosen one answers again (a Bluetooth
//! headset switched on, or done with changing its mode), the recording goes
//! back to it.
//!
//! A listed microphone is not yet one that works: a headset that is only just
//! connecting is in the list and refuses to be opened, and a stuck driver
//! does not answer at all. So a microphone counts as open only once its sound
//! has come. Each opening runs on a side thread with a time limit, with the
//! gate shut (see [`Gate`]): the microphone in use is let go only when the
//! next one already gives sound, so a change makes no gap, and an opening
//! that hangs costs a waiting thread, not the recording.
//!
//! An open microphone is not yet the one it was. When a headset goes into its
//! case, macOS puts another microphone under the running stream: the sound
//! goes on under the old name and at another speed. So it is watched whether
//! the sound comes at the speed it was opened with (see [`Pace`]) and whether
//! the device is still the same one. With no microphone chosen in the app,
//! the recording goes over to another one when macOS does.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use log::{debug, error, info, warn};
use once_cell::sync::Lazy;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Runtime};
use tokio::task::JoinHandle;

use super::devices::lookup::{self, Kind, Microphones};
use super::devices::{AudioDevice, DeviceType};
use super::permissions::{self, Access};
use super::recording_state::RecordingState;
use super::stream::AudioStream;

/// How long the start of a recording waits for the microphone when there is
/// other sound to record. A microphone that takes longer joins the recording
/// that already runs.
const START_WAIT: Duration = Duration::from_millis(1500);
/// How long one microphone may take from the opening to its first sound
const OPEN_LIMIT: Duration = Duration::from_secs(5);
/// The same for the return to the chosen one: the recording has a microphone meanwhile
const RETURN_LIMIT: Duration = Duration::from_secs(15);
/// An open microphone gives sound many times a second, silence too: after
/// this long without any it is lost
const LOST_AFTER: Duration = Duration::from_secs(4);
/// How often the list of microphones is read while one is looked for
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// How long the chosen microphone must be ready before the return to it, in seconds
const STEADY_S: f64 = 5.0;
/// A headset that comes and goes: after so many returns, each soon after the
/// last, the recording stays where it is for `REST_S` seconds
const MAX_RETURNS: u32 = 5;
const REST_S: f64 = 600.0;
/// A headset may become a new device in the system while its microphone
/// starts: only after this long does that mean that it is another one, in seconds
const SETTLE_S: f64 = 5.0;
/// How much sound may come ahead of the clock, in milliseconds
const AHEAD_MS: u64 = 400;
/// The clock and the count of the sound start anew this often, in
/// milliseconds: two clocks never go quite alike
const PACE_WINDOW_MS: u64 = 5000;
/// How long a microphone is heard beside the one in use before it takes its place
const SURE_AFTER: Duration = Duration::from_millis(1000);
/// How long the listing of the microphones may take
const LOOK_LIMIT: Duration = Duration::from_secs(8);
/// The same while the start of a recording waits for it
const START_LOOK_LIMIT: Duration = Duration::from_secs(3);
/// A microphone lost sooner than this after it opened did not really work, in seconds
const WORKED_S: f64 = 60.0;
/// Only zeros for this long go to the journal, in seconds
const SILENT_S: f64 = 10.0;

const NO_ACCESS: &str = "Протокол не має доступу до мікрофона. Дозвольте його: Системні параметри → Приватність і безпека → Мікрофон.";
const NOT_FOUND: &str = "Мікрофон не відкрився: жодного мікрофона не підключено. Підключіть мікрофон або увімкніть звук Mac у списку «Що записувати».";
const NOT_OPENED: &str = "Мікрофон не відкрився: жоден із підключених мікрофонів не відповів. Підключіть навушники або мікрофон ще раз чи виберіть інший: Системні параметри → Звук → Вхід. Щоб записувати нараду без мікрофона, увімкніть звук Mac у списку «Що записувати».";

// ---------------------------------------------------------------------------
// An open microphone
// ---------------------------------------------------------------------------

static CLOCK: Lazy<Instant> = Lazy::new(Instant::now);

/// Whether the sound comes as fast as the clock goes. A microphone cannot
/// give two seconds of sound in one: then another one is under its stream,
/// and its sound would be written slowed down.
#[derive(Default)]
struct Pace {
    /// When the count began, in milliseconds of `CLOCK` + 1; 0: no sound yet
    since: AtomicU64,
    frames: AtomicU64,
}

impl Pace {
    /// Counts what came at `now`; false when it does not fit the clock
    fn fits(&self, now: u64, frames: u64, rate: u32) -> bool {
        let since = self.since.load(Ordering::Relaxed);
        if since == 0 {
            // What the first piece holds was heard before the count began
            self.since.store(now, Ordering::Relaxed);
            return true;
        }
        let rate = u64::from(rate);
        let frames = self.frames.load(Ordering::Relaxed) + frames;
        self.frames.store(frames, Ordering::Relaxed);
        let passed = now.saturating_sub(since);
        if frames * 1000 > (passed + AHEAD_MS) * rate {
            return false;
        }
        if passed >= PACE_WINDOW_MS {
            self.since.store(now, Ordering::Relaxed);
            self.frames.store(0, Ordering::Relaxed);
            return frames * 1000 * 10 >= passed * rate * 6;
        }
        true
    }
}

/// Between the microphone and the recording. Shut, it lets no sound through
/// and only notes that sound comes. Used on the sound thread: no locks.
#[derive(Default)]
pub struct Gate {
    open: AtomicBool,
    failed: AtomicBool,
    /// When sound last came, in milliseconds of `CLOCK` + 1; 0: never
    heard: AtomicU64,
    /// Not only zeros came: a microphone hears at least its own noise, while
    /// a muted or half-connected headset gives exact zeros
    live: AtomicBool,
    /// When sound came first, as `heard`
    first: AtomicU64,
    pace: Pace,
    /// It failed because the sound came at another speed
    off_pace: AtomicBool,
}

impl Gate {
    /// Sound came from the microphone, `channels` samples at a time and
    /// `rate` times a second; true when the recording takes it
    pub fn pass(&self, sound: &[f32], channels: u16, rate: u32) -> bool {
        let now = CLOCK.elapsed().as_millis() as u64 + 1;
        if !self.live.load(Ordering::Relaxed) && sound.iter().any(|s| *s != 0.0) {
            self.live.store(true, Ordering::Relaxed);
        }
        self.heard.store(now, Ordering::Relaxed);
        if self.first.load(Ordering::Relaxed) == 0 {
            self.first.store(now, Ordering::Relaxed);
        }
        if self.failed.load(Ordering::Acquire) {
            return false;
        }
        if !self.pace.fits(now, sound.len() as u64 / u64::from(channels.max(1)), rate) {
            self.off_pace.store(true, Ordering::Release);
            self.fail();
            return false;
        }
        self.open.load(Ordering::Acquire)
    }

    /// The stream itself says that it is over. The recording goes on: another
    /// microphone is looked for.
    pub fn fail(&self) {
        self.failed.store(true, Ordering::Release);
    }

    pub fn open(&self) {
        self.open.store(true, Ordering::Release);
    }

    pub fn shut(&self) {
        self.open.store(false, Ordering::Release);
    }

    fn heard(&self) -> bool {
        self.heard.load(Ordering::Relaxed) != 0
    }

    fn live(&self) -> bool {
        self.live.load(Ordering::Relaxed)
    }

    /// Real sound, and for long enough to know its speed
    fn sure(&self) -> bool {
        let first = self.first.load(Ordering::Relaxed);
        self.live() && first != 0 && self.heard.load(Ordering::Relaxed).saturating_sub(first) >= SURE_AFTER.as_millis() as u64
    }

    /// Why it is lost, for the journal
    fn why(&self) -> &'static str {
        if self.off_pace.load(Ordering::Acquire) {
            "gives sound at another speed: another microphone is under its stream"
        } else if self.failed.load(Ordering::Acquire) {
            "ended its stream"
        } else {
            "gives no sound any more"
        }
    }

    fn lost(&self, after: Duration) -> bool {
        let now = CLOCK.elapsed().as_millis() as u64 + 1;
        self.failed.load(Ordering::Acquire) || now.saturating_sub(self.heard.load(Ordering::Relaxed)) > after.as_millis() as u64
    }
}

/// A microphone whose sound comes. Dropped, it is closed on a side thread: to
/// close a headset that is gone can take long.
pub struct OpenMicrophone {
    pub device: Arc<AudioDevice>,
    pub gate: Arc<Gate>,
    stream: Option<AudioStream>,
    /// Which device of the system it is, if the system said so
    id: Option<u32>,
}

impl OpenMicrophone {
    /// Closes it and waits for that, but not without end
    pub fn close(mut self, limit: Duration) {
        self.gate.shut();
        if let Some(stream) = self.stream.take() {
            let _ = lookup::within(limit, "Closing the microphone", move || stream.stop());
        }
    }
}

impl Drop for OpenMicrophone {
    fn drop(&mut self) {
        self.gate.shut();
        if let Some(stream) = self.stream.take() {
            let _ = std::thread::Builder::new().name("microphone-close".into()).spawn(move || {
                if let Err(e) = stream.stop() {
                    warn!("The microphone's stream did not stop cleanly: {}", e);
                }
            });
        }
    }
}

/// Why a microphone is not open
#[derive(Debug, Clone, PartialEq, Eq)]
enum NotOpened {
    Refused(String),
    /// It opened and gave nothing
    NoSound,
    /// It opened and gave only zeros, with a working microphone in use
    Silent,
    /// No answer to the opening itself
    Hung,
}

/// What must come from a microphone before it counts as open
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Until {
    /// Anything, zeros too: the user may have muted the headset, and then
    /// another microphone is not taken behind their back
    Heard,
    /// Real sound at the right speed: a microphone that works is not left for
    /// one that is silent
    Sure,
}

/// Opens one microphone with the gate shut and waits for its first sound
async fn open(name: &str, state: &Arc<RecordingState>, limit: Duration, until: Until) -> Result<OpenMicrophone, NotOpened> {
    let began = Instant::now();
    let runtime = tokio::runtime::Handle::current();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let device = Arc::new(AudioDevice::new(name.to_string(), DeviceType::Input));
    let state = state.clone();
    std::thread::Builder::new()
        .name("microphone-open".into())
        .spawn(move || {
            let gate = Arc::new(Gate::default());
            let made = runtime
                .block_on(AudioStream::create_microphone(device.clone(), state, gate.clone()))
                .map(|stream| OpenMicrophone { device, gate, stream: Some(stream), id: None });
            // Opened too late: nobody takes it, and dropped here it is closed
            let _ = tx.send(made);
        })
        .map_err(|e| NotOpened::Refused(e.to_string()))?;
    let mut microphone = match tokio::time::timeout(limit, rx).await {
        Ok(Ok(Ok(microphone))) => microphone,
        Ok(Ok(Err(e))) => return Err(NotOpened::Refused(e.to_string())),
        Ok(Err(_)) => return Err(NotOpened::Refused("the opening ended without an answer".into())),
        Err(_) => return Err(NotOpened::Hung),
    };
    while !(microphone.gate.heard() && (until == Until::Heard || microphone.gate.sure())) {
        if microphone.gate.failed.load(Ordering::Acquire) {
            return Err(NotOpened::Refused(microphone.gate.why().into()));
        }
        if began.elapsed() >= limit {
            return Err(if microphone.gate.heard() { NotOpened::Silent } else { NotOpened::NoSound });
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    microphone.id = glance(name).await.and_then(|g| g.id);
    Ok(microphone)
}

/// What came of trying several microphones in turn
struct Opening {
    open: Option<OpenMicrophone>,
    failed: Vec<(String, NotOpened)>,
}

/// The first of `names` that gives sound
async fn open_first(names: Vec<String>, state: Arc<RecordingState>, limit: Duration, until: Until) -> Opening {
    let mut failed = Vec::new();
    for name in names {
        let began = Instant::now();
        match open(&name, &state, limit, until).await {
            Ok(microphone) => {
                info!("MIC-OPENED microphone '{}' gives {} after {} ms", name, if microphone.gate.live() { "sound" } else { "zeros so far" }, began.elapsed().as_millis());
                note_failures(&failed).await;
                return Opening { open: Some(microphone), failed };
            }
            Err(why) => {
                warn!("MIC-NOT-OPENED microphone '{}' after {} ms: {:?}", name, began.elapsed().as_millis(), why);
                failed.push((name, why));
            }
        }
    }
    note_failures(&failed).await;
    Opening { open: None, failed }
}

/// What the system says about the microphones right after one did not open
async fn note_failures(failed: &[(String, NotOpened)]) {
    if failed.is_empty() {
        return;
    }
    for microphone in look(LOOK_LIMIT).await.unwrap_or_default().all {
        info!("MIC-LIST microphone '{}': {}, {}", microphone.name, if microphone.ready { "ready" } else { "not ready" }, microphone.says);
    }
}

/// What can be tried when the list did not come in time
fn unlisted(wanted: Option<&str>, default: Option<String>) -> Microphones {
    let all = wanted.map(|name| lookup::Microphone { name: name.into(), kind: Kind::Other, ready: true, says: String::new() });
    Microphones { default, all: all.into_iter().collect() }
}

/// Which device has this name now, and what macOS uses; None when the system
/// does not answer
async fn glance(name: &str) -> Option<lookup::Glance> {
    let name = name.to_string();
    tokio::task::spawn_blocking(move || lookup::glance(&name)).await.ok().flatten()
}

/// The microphones as they are now; None when the system did not say in time
async fn look(limit: Duration) -> Option<Microphones> {
    tokio::task::spawn_blocking(move || lookup::within(limit, "The list of microphones", lookup::microphones))
        .await
        .ok()
        .flatten()
}

// ---------------------------------------------------------------------------
// The choice (no devices here, only what is known about them)
// ---------------------------------------------------------------------------

/// The microphones to try, best first: the wanted one, the one macOS uses,
/// then the others. A program that shows itself as a microphone, or a phone
/// near by, is taken only when it was chosen in the app or in macOS.
fn order(wanted: Option<&str>, found: &Microphones) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut add = |name: &str| {
        if !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    };
    if let Some(wanted) = wanted {
        if found.default.as_deref() == Some(wanted) || found.all.iter().any(|m| m.name == wanted) {
            add(wanted);
        }
    }
    if let Some(default) = &found.default {
        add(default);
    }
    for kind in [Kind::Usb, Kind::Wired, Kind::BuiltIn, Kind::Bluetooth] {
        for microphone in found.all.iter().filter(|m| m.kind == kind) {
            add(&microphone.name);
        }
    }
    names
}

/// How long a microphone that did not open is left alone, in seconds
fn wait_after(times: u32, why: &NotOpened) -> f64 {
    let step = times.saturating_sub(1) as usize;
    match why {
        // Each try can leave one more thread waiting in the driver, or
        // change the sound in the ears of the one who wears the headset
        NotOpened::Hung | NotOpened::Silent => [60.0, 120.0, 300.0, 600.0][step.min(3)],
        _ => [2.0, 4.0, 8.0, 15.0, 30.0][step.min(4)],
    }
}

#[derive(Debug, PartialEq)]
enum Step {
    Stay,
    /// There is no microphone: the first of these that answers
    Take(Vec<String>),
    /// Another one is in use and the wanted one is ready again
    Return(String),
}

/// What is remembered between two looks at the microphones
#[derive(Debug, Default)]
struct Choice {
    /// The microphone chosen in the app, or the one macOS uses
    wanted: Option<String>,
    /// None was chosen in the app: the wanted one is always macOS's own
    follows: bool,
    /// How many times each did not open, and when it may be tried again
    failures: HashMap<String, (u32, f64)>,
    ready_since: Option<f64>,
    /// Returns that came soon one after another, and when the next may be
    returns: u32,
    rests_until: f64,
}

impl Choice {
    /// Nothing to look for: the wanted microphone is in use
    fn settled(&self, now: f64, current: Option<&str>) -> bool {
        current.is_some() && (self.wanted.is_none() || self.wanted.as_deref() == current || now < self.rests_until)
    }

    /// macOS uses this one now; true when the recording has to go over to it
    fn follow(&mut self, default: Option<&str>) -> bool {
        let Some(default) = default.filter(|d| self.follows && self.wanted.as_deref() != Some(*d)) else { return false };
        self.wanted = Some(default.to_string());
        self.ready_since = None;
        true
    }

    /// macOS has gone over to another microphone, and it is not known yet
    /// that this one does not answer
    fn turning(&self) -> bool {
        self.follows && self.wanted.as_ref().is_some_and(|w| !self.failures.contains_key(w))
    }

    /// The recording went over to the wanted one from one that was in use for `lived` seconds
    fn returned(&mut self, lived: f64, now: f64) {
        self.returns = if lived >= WORKED_S { 1 } else { self.returns + 1 };
        if self.returns >= MAX_RETURNS {
            self.returns = 0;
            self.rests_until = now + REST_S;
        }
    }

    fn step(&mut self, now: f64, current: Option<&str>, found: &Microphones) -> Step {
        // Gone from the list: when it comes back, it is a new connection
        let listed = |name: &str| found.default.as_deref() == Some(name) || found.all.iter().any(|m| m.name == name);
        self.failures.retain(|name, _| listed(name));
        if current.is_none() {
            self.ready_since = None;
            let names: Vec<String> = order(self.wanted.as_deref(), found).into_iter().filter(|n| self.may_try(n, now)).collect();
            return if names.is_empty() { Step::Stay } else { Step::Take(names) };
        }
        if self.settled(now, current) {
            self.ready_since = None;
            return Step::Stay;
        }
        let Some(wanted) = self.wanted.clone() else { return Step::Stay };
        if !found.all.iter().any(|m| m.name == wanted && m.ready) {
            self.ready_since = None;
            return Step::Stay;
        }
        let since = *self.ready_since.get_or_insert(now);
        if now - since < STEADY_S || !self.may_try(&wanted, now) {
            return Step::Stay;
        }
        Step::Return(wanted)
    }

    fn may_try(&self, name: &str, now: f64) -> bool {
        self.failures.get(name).map_or(true, |(_, next)| now >= *next)
    }

    fn failed(&mut self, name: &str, why: &NotOpened, now: f64) {
        let (times, next) = self.failures.entry(name.to_string()).or_insert((0, 0.0));
        *times += 1;
        *next = now + wait_after(*times, why);
    }

    /// A microphone in use was lost after `lived` seconds. One that worked is
    /// tried again at once, one that only opened waits like one that did not.
    fn lost(&mut self, name: &str, lived: f64, now: f64) {
        if lived >= WORKED_S {
            self.returns = 0;
            self.failures.remove(name);
        } else {
            self.failed(name, &NotOpened::NoSound, now);
        }
    }
}

// ---------------------------------------------------------------------------
// What the window shows
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Not among the chosen sources
    Off,
    NoAccess,
    /// The first try is not over yet
    Opening,
    /// The wanted one is recorded
    Wanted,
    /// The wanted one does not answer, another one is recorded
    Other,
    /// None answers
    Missing,
}

/// The microphone of the running recording, for the windows
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Now {
    pub state: State,
    /// The one that is recorded
    pub name: Option<String>,
    pub wanted: Option<String>,
    /// The computer's sound is recorded
    pub system_sound: bool,
}

pub const EVENT: &str = "recording-microphone";
/// What was told last, and by the keeper of which recording
static NOW: Mutex<(u64, Option<Now>)> = Mutex::new((0, None));

/// Tells the windows, once per change. A recording's end is told only while
/// nothing newer is: its keeper may still wait for a headset when the next
/// recording already runs.
fn tell<R: Runtime>(app: &AppHandle<R>, recording: u64, now: Option<Now>) {
    {
        let Ok(mut told) = NOW.lock() else { return };
        if !worth_telling(&told, recording, &now) {
            return;
        }
        *told = (recording, now.clone());
    }
    if let Some(now) = &now {
        info!("MIC-NOW {:?}{}", now.state, if now.system_sound { "" } else { ", without the computer's sound" });
    }
    let _ = app.emit(EVENT, &now);
}

fn worth_telling(told: &(u64, Option<Now>), recording: u64, now: &Option<Now>) -> bool {
    recording >= told.0 && told.1 != *now
}

/// None when nothing is recorded
#[tauri::command]
pub async fn recording_microphone() -> Option<Now> {
    NOW.lock().ok().and_then(|told| told.1.clone())
}

// ---------------------------------------------------------------------------
// The recording's microphone from the start to the end
// ---------------------------------------------------------------------------

/// Looks after the microphone of one recording
pub struct Keeper {
    choice: Choice,
    began: Instant,
    enabled: bool,
    access: bool,
    /// The first try, when it takes longer than the start waits
    opening: Option<JoinHandle<Opening>>,
    current: Option<InUse>,
}

struct InUse {
    name: String,
    gate: Arc<Gate>,
    id: Option<u32>,
    /// When it was put into the recording, in the keeper's seconds
    since: f64,
    /// The journal has it that only zeros come
    silent_told: bool,
}

impl InUse {
    /// The system does not have this device any more: it is gone, or it came
    /// back as a new one. `id`: the device with its name now.
    fn replaced(&mut self, id: Option<u32>, now: f64) -> bool {
        match (self.id, id) {
            (_, None) => true,
            (Some(before), Some(id)) if before != id && now - self.since > SETTLE_S => true,
            _ => {
                self.id = id;
                false
            }
        }
    }
}

/// «Name (input)» of the settings, or the plain name
fn plain_name(name: &str) -> Option<String> {
    let name = name.trim();
    let name = name.strip_suffix("(input)").unwrap_or(name).trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// May the microphone be opened. When macOS has not asked yet, its question
/// is shown and waited for.
async fn allowed() -> bool {
    match permissions::microphone_access() {
        Access::Granted | Access::Unknown => true,
        Access::Denied => false,
        Access::NotAsked => {
            let asked = tokio::task::spawn_blocking(permissions::ask_for_microphone);
            matches!(tokio::time::timeout(Duration::from_secs(60), asked).await, Ok(Ok(true)))
        }
    }
}

impl Keeper {
    /// Opens the recording's microphone, before anything of the recording is
    /// made. `other_sound`: the computer's sound is recorded too, and then
    /// no microphone stops the start. An error only when there would be
    /// nothing to record.
    pub async fn begin(state: &Arc<RecordingState>, requested: Option<&str>, other_sound: bool) -> Result<(Self, Option<OpenMicrophone>), String> {
        let mut keeper = Keeper {
            choice: Choice::default(),
            began: Instant::now(),
            enabled: super::live_levels::sources().0,
            access: true,
            opening: None,
            current: None,
        };
        if !keeper.enabled {
            return Ok((keeper, None));
        }
        keeper.choice.wanted = requested.and_then(plain_name);
        keeper.choice.follows = keeper.choice.wanted.is_none();
        keeper.access = allowed().await;
        if !keeper.access {
            error!("MIC-DENIED macOS does not let the app use the microphone");
            return if other_sound { Ok((keeper, None)) } else { Err(NO_ACCESS.into()) };
        }
        super::live_levels::stop_mic_preview();

        let found = match look(START_LOOK_LIMIT).await {
            Some(found) => found,
            None => {
                let default = tokio::task::spawn_blocking(|| lookup::within(Duration::from_secs(1), "The default microphone", lookup::default_microphone));
                unlisted(keeper.choice.wanted.as_deref(), default.await.ok().flatten().flatten())
            }
        };
        keeper.choice.follow(found.default.as_deref());
        let names = order(keeper.choice.wanted.as_deref(), &found);
        info!("MIC-START {} microphones to try, the wanted one is {}", names.len(), if names.first() == keeper.choice.wanted.as_ref() { "listed" } else { "not listed" });
        if names.is_empty() {
            return if other_sound { Ok((keeper, None)) } else { Err(NOT_FOUND.into()) };
        }
        let mut opening = tokio::spawn(open_first(names, state.clone(), OPEN_LIMIT, Until::Heard));
        if other_sound {
            match tokio::time::timeout(START_WAIT, &mut opening).await {
                Ok(done) => return Ok(keeper.first_opened(done.ok())),
                Err(_) => {
                    info!("MIC-START no microphone after {} ms: the recording starts, the microphone joins it later", START_WAIT.as_millis());
                    keeper.opening = Some(opening);
                    return Ok((keeper, None));
                }
            }
        }
        match keeper.first_opened(opening.await.ok()) {
            (keeper, Some(microphone)) => Ok((keeper, Some(microphone))),
            (_, None) => Err(NOT_OPENED.into()),
        }
    }

    fn first_opened(mut self, opening: Option<Opening>) -> (Self, Option<OpenMicrophone>) {
        let microphone = opening.and_then(|o| self.note(o));
        if let Some(microphone) = &microphone {
            self.current = Some(self.in_use(microphone));
        }
        (self, microphone)
    }

    /// No microphone yet, but the first try is still going on
    pub fn still_opening(&self) -> bool {
        self.opening.is_some()
    }

    fn in_use(&self, microphone: &OpenMicrophone) -> InUse {
        InUse { name: microphone.device.name.clone(), gate: microphone.gate.clone(), id: microphone.id, since: self.seconds(), silent_told: false }
    }

    fn seconds(&self) -> f64 {
        self.began.elapsed().as_secs_f64()
    }

    fn note(&mut self, opening: Opening) -> Option<OpenMicrophone> {
        let now = self.seconds();
        for (name, why) in &opening.failed {
            self.choice.failed(name, why, now);
        }
        opening.open
    }

    fn now(&self, session: &Arc<RecordingState>) -> Now {
        let name = self.current.as_ref().map(|c| c.name.clone());
        let wanted = if name.is_some() && self.choice.turning() { name.clone() } else { self.choice.wanted.clone() };
        let state = match &name {
            _ if !self.enabled => State::Off,
            _ if !self.access => State::NoAccess,
            Some(_) if wanted.is_none() || name == wanted => State::Wanted,
            Some(_) => State::Other,
            None if self.opening.is_some() => State::Opening,
            None => State::Missing,
        };
        Now { state, name, wanted, system_sound: session.get_system_device().is_some() }
    }

    /// Puts an open microphone into the running recording in the place of the
    /// one there, which is closed after that
    fn put_in(&mut self, microphone: OpenMicrophone, session: &Arc<RecordingState>) -> bool {
        let next = self.in_use(&microphone);
        // Either way what comes back is dropped here, outside the recording's lock
        match super::recording_commands::change_microphone(session, Some(microphone)) {
            Ok(_before) => {
                self.current = Some(next);
                true
            }
            Err(_not_taken) => {
                info!("MIC the recording is over: the microphone opened for it is closed");
                false
            }
        }
    }

    /// Looks after the microphone until the recording ends
    pub fn keep<R: Runtime>(mut self, app: AppHandle<R>, session: Arc<RecordingState>) {
        static RECORDINGS: AtomicU64 = AtomicU64::new(0);
        let number = RECORDINGS.fetch_add(1, Ordering::SeqCst) + 1;
        tokio::spawn(async move {
            tell(&app, number, Some(self.now(&session)));
            if let Some(opening) = self.opening.take() {
                if let Some(microphone) = opening.await.ok().and_then(|o| self.note(o)) {
                    self.put_in(microphone, &session);
                }
            }
            let mut looked: Option<Instant> = None;
            while self.enabled && super::recording_commands::session_live(&session) {
                tell(&app, number, Some(self.now(&session)));
                tokio::time::sleep(Duration::from_secs(1)).await;
                if !self.access {
                    // Given in System Settings while the recording runs
                    self.access = permissions::microphone_access() == Access::Granted;
                    continue;
                }
                let mut lost = self.current.as_ref().filter(|c| c.gate.lost(LOST_AFTER)).map(|c| c.gate.why());
                if let Some(name) = self.current.as_ref().map(|c| c.name.clone()).filter(|_| lost.is_none()) {
                    if let Some(seen) = glance(&name).await {
                        let now = self.seconds();
                        if self.current.as_mut().is_some_and(|c| c.replaced(seen.id, now)) {
                            lost = Some("is not in the system any more");
                        }
                        if self.choice.follow(seen.default.as_deref()) {
                            info!("MIC-FOLLOW macOS uses another microphone now");
                        }
                    }
                }
                if let Some(why) = lost {
                    if let Some(InUse { name, since, .. }) = self.current.take() {
                        let now = self.seconds();
                        warn!("MIC-LOST microphone '{}' {} after {:.0} s in use", name, why, now - since);
                        self.choice.lost(&name, now - since, now);
                    }
                    // The windows hear of it once it is known what is recorded instead
                    drop(super::recording_commands::change_microphone(&session, None));
                    looked = None;
                }
                let now = self.seconds();
                if let Some(silent) = self.current.as_mut().filter(|c| !c.silent_told && !c.gate.live() && now - c.since > SILENT_S) {
                    silent.silent_told = true;
                    warn!("MIC-SILENT microphone '{}' gives only zeros for {:.0} s: muted, or not really connected", silent.name, now - silent.since);
                }
                let current = self.current.as_ref().map(|c| c.name.clone());
                if self.choice.settled(now, current.as_deref()) || looked.is_some_and(|at| at.elapsed() < LOOK_EVERY) {
                    continue;
                }
                looked = Some(Instant::now());
                let Some(found) = look(LOOK_LIMIT).await else { continue };
                self.choice.follow(found.default.as_deref());
                let now = self.seconds();
                let (names, limit, until) = match self.choice.step(now, current.as_deref(), &found) {
                    Step::Stay => continue,
                    Step::Take(names) => {
                        // Sound hardware at rest can open and give nothing
                        #[cfg(target_os = "macos")]
                        wake_output(&session).await;
                        (names, OPEN_LIMIT, Until::Heard)
                    }
                    Step::Return(name) => {
                        info!("MIC-RETURN microphone '{}' is ready: it is opened beside the one in use", name);
                        (vec![name], RETURN_LIMIT, Until::Sure)
                    }
                };
                if let Some(microphone) = self.note(open_first(names, session.clone(), limit, until).await) {
                    let before = self.current.as_ref().map(|c| c.since);
                    if self.put_in(microphone, &session) {
                        if let Some(since) = before {
                            let now = self.seconds();
                            self.choice.returned(now - since, now);
                            info!("MIC-RETURN done{}", if now < self.choice.rests_until { ": it comes and goes too often, the next return waits" } else { "" });
                        }
                    }
                }
            }
            debug!("The recording is over: its microphone is not looked after any more");
            // The microphone source is off: said until the recording ends
            while super::recording_commands::session_live(&session) {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            tell(&app, number, None);
        });
    }
}

#[cfg(target_os = "macos")]
async fn wake_output(session: &Arc<RecordingState>) {
    let Some(name) = session.get_system_device().map(|d| d.name.clone()) else { return };
    let wake = super::recording_manager::wake_audio_connection_for_swap(&name);
    match tokio::time::timeout(Duration::from_secs(3), wake).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => warn!("[AUDIO_WAKE] Before a microphone is opened: {}", e),
        Err(_) => warn!("[AUDIO_WAKE] No answer from the output device within 3 s"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::lookup::Microphone;

    fn microphone(name: &str, kind: Kind, ready: bool) -> Microphone {
        Microphone { name: name.into(), kind, ready, says: String::new() }
    }

    fn found(default: Option<&str>, all: &[(&str, Kind, bool)]) -> Microphones {
        Microphones { default: default.map(Into::into), all: all.iter().map(|(n, k, r)| microphone(n, *k, *r)).collect() }
    }

    fn refused() -> NotOpened {
        NotOpened::Refused("unknown error".into())
    }

    #[test]
    fn the_wanted_microphone_first_then_macos_then_what_is_plugged_in() {
        let now = found(
            Some("Headset"),
            &[("Call app", Kind::Other, true), ("Built-in", Kind::BuiltIn, true), ("Headset", Kind::Bluetooth, false), ("Desk", Kind::Usb, true)],
        );
        assert_eq!(order(Some("Headset"), &now), ["Headset", "Desk", "Built-in"]);
        assert_eq!(order(Some("Built-in"), &now), ["Built-in", "Headset", "Desk"]);
        // Not connected: the others in the same order
        assert_eq!(order(Some("At home"), &now), ["Headset", "Desk", "Built-in"]);
        // A program's microphone only when it was chosen
        assert_eq!(order(Some("Call app"), &now)[0], "Call app");
        assert!(order(None, &found(None, &[("Call app", Kind::Other, true)])).is_empty());
    }

    #[test]
    fn with_no_microphone_every_one_is_tried_again_after_a_growing_wait() {
        let mut choice = Choice { wanted: Some("Headset".into()), ..Default::default() };
        let now = found(Some("Headset"), &[("Headset", Kind::Bluetooth, false), ("Desk", Kind::Usb, true)]);
        assert_eq!(choice.step(0.0, None, &now), Step::Take(vec!["Headset".into(), "Desk".into()]));
        choice.failed("Headset", &refused(), 0.0);
        choice.failed("Desk", &NotOpened::Hung, 0.0);
        assert_eq!(choice.step(1.0, None, &now), Step::Stay);
        assert_eq!(choice.step(2.0, None, &now), Step::Take(vec!["Headset".into()]));
        choice.failed("Headset", &refused(), 2.0);
        assert_eq!(choice.step(4.0, None, &now), Step::Stay);
        assert_eq!(choice.step(6.0, None, &now), Step::Take(vec!["Headset".into()]));
        // One that hung is left alone for much longer
        choice.failed("Headset", &refused(), 59.0);
        assert_eq!(choice.step(60.0, None, &now), Step::Take(vec!["Desk".into()]));
    }

    #[test]
    fn a_microphone_plugged_in_again_is_tried_at_once() {
        let mut choice = Choice { wanted: Some("Headset".into()), ..Default::default() };
        let with = found(None, &[("Headset", Kind::Bluetooth, true)]);
        for _ in 0..6 {
            choice.failed("Headset", &NotOpened::Hung, 0.0);
        }
        assert_eq!(choice.step(10.0, None, &with), Step::Stay);
        assert_eq!(choice.step(12.0, None, &found(None, &[])), Step::Stay);
        assert_eq!(choice.step(14.0, None, &with), Step::Take(vec!["Headset".into()]));
    }

    #[test]
    fn the_recording_returns_to_the_wanted_microphone_only_once_it_is_steady() {
        let mut choice = Choice { wanted: Some("Headset".into()), ..Default::default() };
        let half = found(Some("Desk"), &[("Headset", Kind::Bluetooth, false), ("Desk", Kind::Usb, true)]);
        let ready = found(Some("Desk"), &[("Headset", Kind::Bluetooth, true), ("Desk", Kind::Usb, true)]);
        assert_eq!(choice.step(0.0, Some("Desk"), &half), Step::Stay);
        assert_eq!(choice.step(2.0, Some("Desk"), &ready), Step::Stay);
        assert_eq!(choice.step(4.0, Some("Desk"), &half), Step::Stay);
        assert_eq!(choice.step(6.0, Some("Desk"), &ready), Step::Stay);
        assert_eq!(choice.step(10.0, Some("Desk"), &ready), Step::Stay);
        assert_eq!(choice.step(11.0, Some("Desk"), &ready), Step::Return("Headset".into()));
        // It did not open: the one in use stays, and the next try waits
        choice.failed("Headset", &refused(), 11.0);
        assert_eq!(choice.step(12.0, Some("Desk"), &ready), Step::Stay);
        assert_eq!(choice.step(13.0, Some("Desk"), &ready), Step::Return("Headset".into()));
        assert!(choice.settled(14.0, Some("Headset")));
        assert_eq!(choice.step(14.0, Some("Headset"), &ready), Step::Stay);
    }

    #[test]
    fn a_microphone_that_worked_is_taken_again_at_once_one_that_only_opened_waits() {
        let mut choice = Choice { wanted: Some("Headset".into()), ..Default::default() };
        let now = found(None, &[("Headset", Kind::Bluetooth, true), ("Desk", Kind::Usb, true)]);
        choice.lost("Headset", 600.0, 1000.0);
        assert_eq!(choice.step(1000.0, None, &now), Step::Take(vec!["Headset".into(), "Desk".into()]));
        choice.lost("Headset", 4.0, 1010.0);
        assert_eq!(choice.step(1010.0, None, &now), Step::Take(vec!["Desk".into()]));
        choice.lost("Headset", 4.0, 1020.0);
        assert_eq!(choice.step(1023.0, None, &now), Step::Take(vec!["Desk".into()]));
        assert_eq!(choice.step(1024.0, None, &now), Step::Take(vec!["Headset".into(), "Desk".into()]));
    }

    #[test]
    fn a_headset_that_comes_and_goes_is_left_alone_for_a_while() {
        let mut choice = Choice { wanted: Some("Headset".into()), ..Default::default() };
        let ready = found(None, &[("Headset", Kind::Bluetooth, true), ("Desk", Kind::Usb, true)]);
        for i in 0..MAX_RETURNS {
            assert!(!choice.settled(f64::from(i) * 20.0, Some("Desk")));
            choice.returned(10.0, f64::from(i) * 20.0);
        }
        // The last return was at 80 s
        assert_eq!(choice.step(100.0, Some("Desk"), &ready), Step::Stay);
        assert_eq!(choice.step(600.0, Some("Desk"), &ready), Step::Stay);
        // With no microphone at all it is still taken
        assert!(matches!(choice.step(601.0, None, &ready), Step::Take(_)));
        assert_eq!(choice.step(700.0, Some("Desk"), &ready), Step::Stay);
        assert_eq!(choice.step(705.0, Some("Desk"), &ready), Step::Return("Headset".into()));
        // Put away and taken again now and then through a long meeting: always followed
        let mut choice = Choice { wanted: Some("Headset".into()), ..Default::default() };
        for i in 0..20 {
            choice.returned(300.0, f64::from(i) * 600.0);
            assert!(!choice.settled(f64::from(i) * 600.0 + 1.0, Some("Desk")));
        }
    }

    #[test]
    fn with_none_chosen_in_the_app_the_recording_goes_where_macos_goes() {
        let mut choice = Choice { follows: true, ..Default::default() };
        assert!(choice.follow(Some("Headset")));
        assert!(!choice.follow(Some("Headset")));
        // Nothing said is not a change
        assert!(!choice.follow(None));
        assert_eq!(choice.wanted.as_deref(), Some("Headset"));
        // The headset is in its case: macOS uses the built-in one at once
        assert!(choice.follow(Some("Built-in")));
        assert!(choice.turning());
        let away = found(Some("Built-in"), &[("Headset", Kind::Bluetooth, true), ("Built-in", Kind::BuiltIn, true)]);
        choice.lost("Headset", 20.0, 20.0);
        assert_eq!(choice.step(20.0, None, &away), Step::Take(vec!["Built-in".into()]));
        assert!(choice.settled(21.0, Some("Built-in")));
        // And out of it again
        let back = found(Some("Headset"), &[("Headset", Kind::Bluetooth, true), ("Built-in", Kind::BuiltIn, true)]);
        assert!(choice.follow(Some("Headset")));
        assert_eq!(choice.step(75.0, Some("Built-in"), &back), Step::Stay);
        assert_eq!(choice.step(80.0, Some("Built-in"), &back), Step::Return("Headset".into()));
        choice.failed("Headset", &refused(), 80.0);
        assert!(!choice.turning());
        // One chosen in the app stays the wanted one
        let mut choice = Choice { wanted: Some("Headset".into()), ..Default::default() };
        assert!(!choice.follow(Some("Built-in")));
        assert_eq!(choice.wanted.as_deref(), Some("Headset"));
    }

    #[test]
    fn a_device_that_went_and_came_back_is_not_the_one_in_use() {
        let mut one = InUse { name: "Headset".into(), gate: Arc::new(Gate::default()), id: None, since: 100.0, silent_told: false };
        assert!(!one.replaced(Some(7), 101.0));
        // It may get a new number while its microphone starts
        assert!(!one.replaced(Some(8), 102.0));
        assert!(!one.replaced(Some(8), 200.0));
        assert!(one.replaced(Some(9), 201.0));
        assert!(one.replaced(None, 101.0));
    }

    #[test]
    fn sound_that_comes_at_another_speed_is_noticed_at_once() {
        /// Pieces of 10 ms at `rate` for `ms`; when it stopped to fit
        fn run(pace: &Pace, from: u64, ms: u64, rate: u64) -> Option<u64> {
            (0..ms / 10).map(|i| i * 10).find(|at| !pace.fits(from + at, rate / 100, 24_000))
        }
        // An hour at the right speed, with a clock that is a little off
        assert_eq!(run(&Pace::default(), 1, 3_600_000, 24_000), None);
        assert_eq!(run(&Pace::default(), 1, 3_600_000, 24_100), None);
        // Twice as much sound as time
        let pace = Pace::default();
        assert_eq!(run(&pace, 1, 20_000, 24_000), None);
        let noticed = run(&pace, 20_001, 10_000, 48_000).unwrap();
        assert!(noticed <= 500, "{noticed}");
        // Half as much
        let pace = Pace::default();
        assert_eq!(run(&pace, 1, 20_000, 24_000), None);
        assert!(run(&pace, 20_001, 20_000, 12_000).unwrap() <= 2 * PACE_WINDOW_MS);
        // A short stall is no other speed
        let pace = Pace::default();
        assert_eq!(run(&pace, 1, 12_000, 24_000), None);
        assert_eq!(run(&pace, 13_000, 12_000, 24_000), None);
    }

    #[test]
    fn a_microphone_in_use_that_nobody_chose_is_kept() {
        let mut choice = Choice::default();
        let now = found(Some("Desk"), &[("Desk", Kind::Usb, true), ("Headset", Kind::Bluetooth, true)]);
        assert!(!choice.settled(0.0, None));
        assert_eq!(choice.step(0.0, None, &now), Step::Take(vec!["Desk".into(), "Headset".into()]));
        assert!(choice.settled(0.0, Some("Desk")));
    }

    #[test]
    fn the_end_of_an_older_recording_does_not_hide_the_microphone_of_the_next() {
        let now = |name: &str| Some(Now { state: State::Wanted, name: Some(name.into()), wanted: Some(name.into()), system_sound: true });
        let told = (2, now("Desk"));
        assert!(!worth_telling(&told, 1, &None));
        assert!(!worth_telling(&told, 2, &now("Desk")));
        assert!(worth_telling(&told, 2, &None));
        assert!(worth_telling(&told, 3, &now("Headset")));
    }

    #[test]
    fn a_name_from_the_settings_loses_its_mark() {
        assert_eq!(plain_name("Desk (input)").as_deref(), Some("Desk"));
        assert_eq!(plain_name("Desk").as_deref(), Some("Desk"));
        assert_eq!(plain_name(" (input)"), None);
    }

    #[test]
    fn the_gate_notes_sound_and_lets_it_through_only_when_open() {
        let gate = Gate::default();
        assert!(!gate.heard());
        assert!(!gate.pass(&[0.0; 4], 1, 48_000));
        assert!(gate.heard());
        assert!(!gate.lost(Duration::from_secs(4)));
        gate.open();
        assert!(gate.pass(&[0.0; 4], 1, 48_000));
        std::thread::sleep(Duration::from_millis(30));
        assert!(gate.lost(Duration::from_millis(10)));
        assert!(gate.pass(&[0.0; 4], 1, 48_000) && !gate.lost(Duration::from_millis(10)));
        gate.fail();
        assert!(gate.lost(Duration::from_secs(4)));
        assert!(!gate.live());
        gate.shut();
        assert!(!gate.pass(&[0.0; 4], 1, 48_000));
        // Zeros are not yet a microphone that hears, its faintest noise is
        gate.pass(&[0.0, 0.0, 1e-6], 1, 48_000);
        assert!(gate.live());
    }

    #[test]
    fn without_a_list_the_wanted_microphone_and_the_one_of_macos_are_tried() {
        assert_eq!(order(Some("Headset"), &unlisted(Some("Headset"), Some("Desk".into()))), ["Headset", "Desk"]);
        assert_eq!(order(None, &unlisted(None, Some("Desk".into()))), ["Desk"]);
        assert!(order(None, &unlisted(None, None)).is_empty());
    }

    #[test]
    fn a_headset_that_is_silent_is_not_opened_again_and_again() {
        let mut choice = Choice { wanted: Some("Headset".into()), ..Default::default() };
        let ready = found(None, &[("Headset", Kind::Bluetooth, true), ("Desk", Kind::Usb, true)]);
        assert_eq!(choice.step(0.0, Some("Desk"), &ready), Step::Stay);
        assert_eq!(choice.step(5.0, Some("Desk"), &ready), Step::Return("Headset".into()));
        choice.failed("Headset", &NotOpened::Silent, 20.0);
        assert_eq!(choice.step(79.0, Some("Desk"), &ready), Step::Stay);
        assert_eq!(choice.step(80.0, Some("Desk"), &ready), Step::Return("Headset".into()));
    }

    #[tokio::test]
    async fn microphones_that_are_not_there_are_all_told_as_not_opened() {
        let names = vec!["__none_1__".to_string(), "__none_2__".to_string()];
        let opening = open_first(names, RecordingState::new(), Duration::from_secs(10), Until::Heard).await;
        assert!(opening.open.is_none());
        assert_eq!(opening.failed.len(), 2);
        assert!(opening.failed.iter().all(|(_, why)| matches!(why, NotOpened::Refused(_))));
    }

    #[test]
    fn a_start_without_a_microphone_is_not_called_a_matter_of_access() {
        for text in [NOT_FOUND, NOT_OPENED] {
            assert!(text.starts_with("Мікрофон не відкрився: "));
            assert!(!text.contains("доступу"));
        }
        assert!(NO_ACCESS.contains("доступу до мікрофона"));
    }
}
