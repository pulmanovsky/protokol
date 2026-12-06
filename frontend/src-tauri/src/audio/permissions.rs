// macOS audio permissions handling
use anyhow::Result;
use log::{info, warn, error};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;

use super::recording_state::DeviceType;

#[cfg(target_os = "macos")]
use std::process::Command;

/// Check if the app has Audio Capture permission (required for Core Audio taps on macOS 14.4+)
///
/// Note: Core Audio taps require NSAudioCaptureUsageDescription in Info.plist.
/// When the app first attempts to create a Core Audio tap, macOS will automatically
/// show a permission dialog to the user. If permission is denied, the tap will return
/// silence (all zeros).
///
/// This function returns true because the actual permission prompt happens automatically
/// when AudioHardwareCreateProcessTap is called by the cidre library.
#[cfg(target_os = "macos")]
pub fn check_screen_recording_permission() -> bool {
    info!("ℹ️  Core Audio tap requires Audio Capture permission (macOS 14.4+)");
    info!("📍 Permission dialog will appear automatically when recording starts");
    info!("   If already granted: System Settings → Privacy & Security → Audio Capture");

    // Always return true - the actual permission dialog is triggered by Core Audio API
    true
}

#[cfg(not(target_os = "macos"))]
pub fn check_screen_recording_permission() -> bool {
    true // Not required on other platforms
}

/// Request Audio Capture permission from the user
/// This will open System Settings to the Privacy & Security page
#[cfg(target_os = "macos")]
pub fn request_screen_recording_permission() -> Result<()> {
    info!("🔐 Opening System Settings for Audio Capture permission...");

    // Open System Settings to Privacy & Security page
    // Note: There's no direct URL for Audio Capture, so we open the main Privacy page
    let result = Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security")
        .spawn();

    match result {
        Ok(_) => {
            info!("✅ Opened System Settings - navigate to Privacy & Security → Audio Capture");
            info!("👉 Please enable Audio Capture permission and restart the app");
            Ok(())
        }
        Err(e) => {
            error!("❌ Failed to open System Settings: {}", e);
            Err(anyhow::anyhow!("Failed to open System Settings: {}", e))
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn request_screen_recording_permission() -> Result<()> {
    Ok(()) // Not required on other platforms
}

/// Check and request Audio Capture permission if not granted
/// Returns true if permission is granted, false otherwise
pub fn ensure_screen_recording_permission() -> bool {
    if check_screen_recording_permission() {
        return true;
    }

    warn!("Audio Capture permission not granted - requesting...");

    if let Err(e) = request_screen_recording_permission() {
        error!("Failed to request Audio Capture permission: {}", e);
        return false;
    }

    false // Permission will be granted after restart
}



/// Trigger system audio permission request and verify it was granted
/// Returns Ok(true) if permission granted (tap created successfully), Ok(false) if denied
#[cfg(target_os = "macos")]
pub fn trigger_system_audio_permission() -> Result<bool> {
    info!("🔐 Triggering Audio Capture permission request...");

    // Try to create a Core Audio capture - this triggers the permission dialog
    // if NSAudioCaptureUsageDescription is present in Info.plist
    // NOTE: We only create the tap, don't start streaming - similar to mic permission approach
    match crate::audio::capture::CoreAudioCapture::new() {
        Ok(_capture) => {
            info!("✅ Core Audio tap created successfully");
            // Sleep briefly to allow permission dialog to appear (if shown)
            // Similar to microphone permission handling in discovery.rs
            std::thread::sleep(std::time::Duration::from_millis(500));
            info!("✅ Audio Capture permission appears to be granted");
            // Note: On macOS, even with permission denied, tap creation may succeed
            // but audio will be silence. For onboarding, we just check tap creation.
            Ok(true)
        }
        Err(e) => {
            let error_msg = e.to_string().to_lowercase();
            if error_msg.contains("permission") || error_msg.contains("denied") {
                info!("🔐 Audio Capture permission denied");
                info!("👉 Please grant Audio Capture permission in System Settings");
                return Ok(false);
            }
            warn!("⚠️ Failed to create Core Audio tap: {}", e);
            // If tap creation fails for other reasons, still return false
            // as we can't verify permission status
            Ok(false)
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn trigger_system_audio_permission() -> Result<bool> {
    // System audio permissions not required on other platforms
    info!("System audio permissions not required on this platform");
    Ok(true)
}

/// Tauri command to trigger system audio permission request
/// Returns true if permission was granted (stream created), false if denied
#[tauri::command]
pub async fn trigger_system_audio_permission_command() -> Result<bool, String> {
    // Run in blocking task to avoid blocking the async runtime
    tokio::task::spawn_blocking(|| {
        trigger_system_audio_permission()
    })
    .await
    .map_err(|e| format!("Task join error: {}", e))?
    .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// What macOS has allowed
// ---------------------------------------------------------------------------

/// macOS's answer for one kind of access
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Granted,
    Denied,
    /// macOS has not asked yet
    NotAsked,
    /// No answer could be had: nothing is said about this access
    Unknown,
}

/// What a recording needs from macOS, as it stands now
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct AccessState {
    pub microphone: Access,
    /// «System Audio Recording Only»: without it the tap on the computer's
    /// sound starts as usual and gives silence, with no error
    pub system_sound: Access,
}

/// The system's answer as a number: 0 allowed, 1 denied, 2 not asked
fn access_from(answer: Option<i32>) -> Access {
    match answer {
        Some(0) => Access::Granted,
        Some(1) => Access::Denied,
        Some(2) => Access::NotAsked,
        _ => Access::Unknown,
    }
}

/// What this run of the app has learned about one access, newer than the
/// answer the system's library remembers: macOS's own answer to a request,
/// or sound that is not silence from the source (macOS gives silence to an
/// app that is not allowed).
struct Learned(AtomicU8);

impl Learned {
    const NOTHING: u8 = 0;
    const ALLOWED: u8 = 1;
    const REFUSED: u8 = 2;

    const fn new() -> Self {
        Self(AtomicU8::new(Self::NOTHING))
    }

    fn get(&self) -> Option<bool> {
        match self.0.load(Ordering::Relaxed) {
            Self::ALLOWED => Some(true),
            Self::REFUSED => Some(false),
            _ => None,
        }
    }

    fn set(&self, allowed: bool) {
        self.0.store(if allowed { Self::ALLOWED } else { Self::REFUSED }, Ordering::Relaxed);
    }
}

static MICROPHONE_LEARNED: Learned = Learned::new();
static SYSTEM_SOUND_LEARNED: Learned = Learned::new();

/// Below this a sample counts as silence
const SILENCE: f32 = 1e-6;

fn is_sound(samples: &[f32]) -> bool {
    samples.iter().any(|s| s.is_finite() && s.abs() > SILENCE)
}

/// Called with the samples of a running stream: real sound is proof of the access
pub fn sound_heard(device_type: &DeviceType, samples: &[f32]) {
    let learned = match device_type {
        DeviceType::Microphone => &MICROPHONE_LEARNED,
        DeviceType::System => &SYSTEM_SOUND_LEARNED,
    };
    if learned.get() != Some(true) && is_sound(samples) {
        learned.set(true);
    }
}

/// The system's answer, set right by what this run has learned. The system's
/// library answers from what it learned at its first call in a run and does
/// not ask macOS again, so its «not asked» or «denied» may be older than the
/// leave itself (the microphone allowed in macOS's question, and the window
/// still saying «no access»).
fn with_learned(answer: Access, learned: Option<bool>) -> Access {
    match learned {
        Some(true) => Access::Granted,
        Some(false) => Access::Denied,
        None => answer,
    }
}

/// The microphone: the system's library, then AVFoundation's status
/// (0 not determined, 1 restricted, 2 denied, 3 authorized)
fn microphone_answer(library: Access, status: Option<isize>) -> Access {
    match (library, status) {
        (Access::Granted, _) | (_, Some(3)) => Access::Granted,
        (Access::Denied, _) | (_, Some(1 | 2)) => Access::Denied,
        (Access::NotAsked, _) | (_, Some(0)) => Access::NotAsked,
        _ => Access::Unknown,
    }
}

pub fn microphone_access() -> Access {
    #[cfg(target_os = "macos")]
    let library = access_from(tcc::preflight(tcc::MICROPHONE));
    #[cfg(not(target_os = "macos"))]
    let library = Access::Unknown;
    let status = super::devices::lookup::microphone_status();
    with_learned(microphone_answer(library, status), MICROPHONE_LEARNED.get())
}

#[cfg(target_os = "macos")]
fn system_sound_answer() -> Access {
    access_from(tcc::preflight(tcc::SYSTEM_SOUND))
}

#[cfg(not(target_os = "macos"))]
fn system_sound_answer() -> Access {
    Access::Granted
}

pub fn system_sound_access() -> Access {
    with_learned(system_sound_answer(), SYSTEM_SOUND_LEARNED.get())
}

/// The access as it stands; each change goes to the journal once
pub fn access_now() -> AccessState {
    static NOTED: Mutex<Option<AccessState>> = Mutex::new(None);
    let now = AccessState { microphone: microphone_access(), system_sound: system_sound_access() };
    if let Ok(mut noted) = NOTED.lock() {
        if *noted != Some(now) {
            info!(
                "ACCESS given by macOS: microphone {:?}, the computer's sound {:?} (learned in this run: {:?} and {:?}), screen recording {}",
                now.microphone,
                now.system_sound,
                MICROPHONE_LEARNED.get(),
                SYSTEM_SOUND_LEARNED.get(),
                if screen_recording_allowed() { "allowed" } else { "not allowed (window titles of other apps unreadable; not needed for recording)" }
            );
            *noted = Some(now);
        }
    }
    now
}

/// The screen-recording access (never asked for: only window titles of
/// other apps depend on it), as macOS answers without asking
pub fn screen_recording_allowed() -> bool {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "CoreGraphics", kind = "framework")]
        extern "C" {
            fn CGPreflightScreenCaptureAccess() -> bool;
        }
        unsafe { CGPreflightScreenCaptureAccess() }
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Said in the journal when a recording starts without the computer's sound
pub fn note_at_recording_start(system_sound_wanted: bool) {
    let now = access_now();
    if system_sound_wanted && matches!(now.system_sound, Access::Denied | Access::NotAsked) {
        warn!("macOS does not let the app record the computer's sound ({:?}): the call's sound will be silence", now.system_sound);
    }
}

/// One question to macOS at a time
#[cfg(target_os = "macos")]
static ASKING: Mutex<()> = Mutex::new(());

/// macOS's own answer: its question on the screen when it has not asked yet,
/// the answer at once when it has one. The answer is kept, because it is
/// newer than anything the status calls remember.
#[cfg(target_os = "macos")]
fn ask(service: &'static std::ffi::CStr, learned: &Learned) -> Option<bool> {
    let answer = tcc::request(service);
    if let Some(allowed) = answer {
        learned.set(allowed);
    }
    answer
}

/// What was denied is asked again: macOS answers a decided thing at once,
/// with no question, and the answer is new when the switch in System
/// Settings was turned meanwhile.
#[cfg(target_os = "macos")]
fn ask_again(service: &'static std::ffi::CStr, learned: &Learned, given_up: &std::sync::atomic::AtomicBool) {
    if given_up.load(Ordering::Relaxed) {
        return;
    }
    let began = std::time::Instant::now();
    let answer = ask(service, learned);
    // An answer that took its time means a question was on the screen. That
    // was not meant, and it is not tried again in this run.
    if began.elapsed() > std::time::Duration::from_secs(1) {
        given_up.store(true, Ordering::Relaxed);
        warn!("macOS put its question for {:?} when only its answer was wanted ({:?}); it is asked again only by a press", service, answer);
    }
}

/// The access after asking macOS again about what was denied. Used when the
/// window comes forward: that is when the user returns from System Settings.
/// A «not asked» is left alone: asking would put macOS's question on the
/// screen unbidden.
fn access_looked_again() -> AccessState {
    #[cfg(target_os = "macos")]
    {
        use std::sync::atomic::AtomicBool;
        static MICROPHONE_GIVEN_UP: AtomicBool = AtomicBool::new(false);
        static SYSTEM_SOUND_GIVEN_UP: AtomicBool = AtomicBool::new(false);
        // A question the user is answering now is not doubled
        if let Ok(_one) = ASKING.try_lock() {
            if microphone_access() == Access::Denied {
                ask_again(tcc::MICROPHONE, &MICROPHONE_LEARNED, &MICROPHONE_GIVEN_UP);
            }
            if system_sound_access() == Access::Denied {
                ask_again(tcc::SYSTEM_SOUND, &SYSTEM_SOUND_LEARNED, &SYSTEM_SOUND_GIVEN_UP);
            }
        };
    }
    access_now()
}

/// `fresh`: the window came forward or the user opened the guide, so a
/// «denied» is asked again; the regular looks take what is known
#[tauri::command]
pub async fn access_state(fresh: Option<bool>) -> AccessState {
    if fresh == Some(true) {
        if let Ok(now) = tokio::task::spawn_blocking(access_looked_again).await {
            return now;
        }
    }
    access_now()
}

/// macOS's own answer for the microphone: its question when it has not asked
/// yet, the answer at once when it has one. True when the microphone is
/// allowed. Blocks while the question is on the screen.
pub fn ask_for_microphone() -> bool {
    #[cfg(target_os = "macos")]
    {
        if tcc::reachable() {
            let _one = ASKING.lock();
            let answer = ask(tcc::MICROPHONE, &MICROPHONE_LEARNED);
            info!("macOS was asked for the microphone: {:?}", answer);
            return access_now().microphone == Access::Granted;
        }
    }
    // No way to ask: opening the microphone makes macOS put its question
    if let Err(e) = super::devices::trigger_audio_permission() {
        warn!("The microphone could not be opened to make macOS ask: {}", e);
    }
    access_now().microphone == Access::Granted
}

/// macOS puts its question about the computer's sound, when it still asks.
/// Returns the access as it stands after the answer (after a denial macOS
/// does not ask again: then only System Settings help).
#[tauri::command]
pub async fn request_system_sound_access() -> Result<AccessState, String> {
    tokio::task::spawn_blocking(|| {
        #[cfg(target_os = "macos")]
        {
            let _one = ASKING.lock();
            let answer = ask(tcc::SYSTEM_SOUND, &SYSTEM_SOUND_LEARNED);
            info!("macOS was asked for the computer's sound: {:?}", answer);
        }
        access_now()
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
mod tcc {
    //! macOS has no public way to ask whether the computer's sound may be
    //! recorded. The system's own library answers; when it cannot be
    //! reached, nothing is said about the access.
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use std::ffi::CStr;
    use std::os::raw::{c_char, c_int, c_void};

    pub const SYSTEM_SOUND: &CStr = c"kTCCServiceAudioCapture";
    pub const MICROPHONE: &CStr = c"kTCCServiceMicrophone";
    const LIBRARY: &CStr = c"/System/Library/PrivateFrameworks/TCC.framework/Versions/A/TCC";
    const RTLD_NOW: c_int = 2;

    extern "C" {
        fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    }

    fn symbol(name: &CStr) -> Option<*mut c_void> {
        let library = unsafe { dlopen(LIBRARY.as_ptr(), RTLD_NOW) };
        if library.is_null() {
            return None;
        }
        let found = unsafe { dlsym(library, name.as_ptr()) };
        (!found.is_null()).then_some(found)
    }

    /// The library can be asked for a question on the screen
    pub fn reachable() -> bool {
        symbol(c"TCCAccessRequest").is_some()
    }

    /// The service's name as the library takes it (an NSString is a CFString)
    fn service(name: &CStr) -> Option<*mut AnyObject> {
        let class = AnyClass::get(c"NSString")?;
        let string: *mut AnyObject = unsafe { msg_send![class, stringWithUTF8String: name.as_ptr()] };
        (!string.is_null()).then_some(string)
    }

    /// 0 allowed, 1 denied, 2 not asked; None when there is no answer
    pub fn preflight(name: &CStr) -> Option<i32> {
        let found = symbol(c"TCCAccessPreflight")?;
        let ask: unsafe extern "C" fn(*mut AnyObject, *const c_void) -> c_int = unsafe { std::mem::transmute(found) };
        let service = service(name)?;
        Some(unsafe { ask(service, std::ptr::null()) })
    }

    /// macOS puts its question (when it still asks) and this waits for the answer
    pub fn request(name: &CStr) -> Option<bool> {
        let found = symbol(c"TCCAccessRequest")?;
        let ask: unsafe extern "C" fn(*mut AnyObject, *const c_void, *const c_void) = unsafe { std::mem::transmute(found) };
        let service = service(name)?;
        let (tx, rx) = std::sync::mpsc::channel::<bool>();
        let block = block2::RcBlock::new(move |granted: Bool| {
            let _ = tx.send(granted.as_bool());
        });
        let answer = &*block as *const _ as *const c_void;
        unsafe { ask(service, std::ptr::null(), answer) };
        rx.recv_timeout(std::time::Duration::from_secs(120)).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_systems_answer_is_read_as_access() {
        assert_eq!(access_from(Some(0)), Access::Granted);
        assert_eq!(access_from(Some(1)), Access::Denied);
        assert_eq!(access_from(Some(2)), Access::NotAsked);
        // No answer, or one that is not known: nothing is said
        assert_eq!(access_from(None), Access::Unknown);
        assert_eq!(access_from(Some(7)), Access::Unknown);
        // As the window gets it
        let state = AccessState { microphone: Access::Granted, system_sound: Access::NotAsked };
        assert_eq!(serde_json::to_string(&state).unwrap(), r#"{"microphone":"granted","system_sound":"not_asked"}"#);
    }

    #[test]
    fn the_microphone_is_read_from_both_answers() {
        // The library's answer first; AVFoundation's status where the library says nothing certain
        assert_eq!(microphone_answer(Access::Granted, Some(0)), Access::Granted);
        assert_eq!(microphone_answer(Access::NotAsked, Some(3)), Access::Granted);
        assert_eq!(microphone_answer(Access::Denied, Some(0)), Access::Denied);
        assert_eq!(microphone_answer(Access::Unknown, Some(2)), Access::Denied);
        assert_eq!(microphone_answer(Access::Unknown, Some(1)), Access::Denied);
        assert_eq!(microphone_answer(Access::NotAsked, None), Access::NotAsked);
        assert_eq!(microphone_answer(Access::Unknown, Some(0)), Access::NotAsked);
        assert_eq!(microphone_answer(Access::Unknown, None), Access::Unknown);
    }

    #[test]
    fn what_this_run_learned_stands_over_a_remembered_answer() {
        // Allowed in macOS's question after the first look: the remembered answer stays «not asked»
        assert_eq!(with_learned(Access::NotAsked, Some(true)), Access::Granted);
        // Switched on in System Settings after a denial
        assert_eq!(with_learned(Access::Denied, Some(true)), Access::Granted);
        assert_eq!(with_learned(Access::Unknown, Some(true)), Access::Granted);
        // «Don't Allow» in macOS's question: the way goes through System Settings from here
        assert_eq!(with_learned(Access::NotAsked, Some(false)), Access::Denied);
        // Nothing learned: the answer is taken as it is
        assert_eq!(with_learned(Access::NotAsked, None), Access::NotAsked);
        assert_eq!(with_learned(Access::Denied, None), Access::Denied);
        assert_eq!(with_learned(Access::Granted, None), Access::Granted);

        let learned = Learned::new();
        assert_eq!(learned.get(), None);
        learned.set(false);
        assert_eq!(learned.get(), Some(false));
        learned.set(true);
        assert_eq!(learned.get(), Some(true));
    }

    #[test]
    fn only_sound_that_is_not_silence_is_proof() {
        // What an app without the access gets, and what cannot be told from it
        assert!(!is_sound(&[]));
        assert!(!is_sound(&[0.0; 480]));
        assert!(!is_sound(&[0.0, -0.0, 1e-9, f32::NAN, f32::INFINITY]));
        // A quiet room in a real microphone is far above that
        assert!(is_sound(&[0.0, 0.002, -0.001]));
        assert!(is_sound(&[0.0, -0.3]));
    }

    #[test]
    fn test_check_permission() {
        let has_permission = check_screen_recording_permission();
        println!("Has Screen Recording permission: {}", has_permission);
    }
}