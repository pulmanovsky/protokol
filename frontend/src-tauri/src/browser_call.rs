//! A Google Meet call open in a web browser (Chrome, Edge …) instead of
//! Protokol's own Meet window.
//!
//! In a browser the app gets only the mixed sound of the call: no
//! participants' names and no voice of each one apart, so the speakers are
//! told apart by voice alone, with mistakes. When a browser uses the
//! microphone, the app offers once to open the meeting in its window
//! («Відкрити в Протоколі», meet/live.rs), and «Почати запис» asks first.
//!
//! Seen without any new access: Core Audio's process list (macOS 14.2 and
//! later) tells which programs use the microphone now. Window titles («Meet –
//! abc-defg-hij») come only with the screen-recording access, which Protokol
//! does not need for the computer's sound; when they come, they give the
//! meeting's link at once. Otherwise, after «Відкрити в Протоколі», the
//! link is read from the browser's tabs by Apple Events (macOS asks once
//! whether Protokol may control the browser); refused or not possible, the
//! app asks for the link.

use serde::Serialize;
use tauri::{AppHandle, Runtime};

use crate::meet::links;

/// A Google Meet call in a browser
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BrowserCall {
    /// The browser as people call it («Chrome»)
    pub browser: String,
    /// https://meet.google.com/<code> when a window title shows the code
    /// (with the screen-recording access only)
    pub link: Option<String>,
}

/// Browsers: the start of the bundle id of the program that uses the
/// microphone (Chromium browsers record in a helper with the same start),
/// the name of the app that owns the windows, the name people use, and the
/// bundle id that answers Apple Events about its tabs (None: it has none)
const BROWSERS: &[(&str, &str, &str, Option<&str>)] = &[
    ("com.google.Chrome", "Google Chrome", "Chrome", Some("com.google.Chrome")),
    ("com.microsoft.edgemac", "Microsoft Edge", "Edge", Some("com.microsoft.edgemac")),
    ("com.brave.Browser", "Brave Browser", "Brave", Some("com.brave.Browser")),
    ("company.thebrowser.Browser", "Arc", "Arc", Some("company.thebrowser.Browser")),
    ("com.operasoftware.Opera", "Opera", "Opera", None),
    ("com.vivaldi.Vivaldi", "Vivaldi", "Vivaldi", Some("com.vivaldi.Vivaldi")),
    ("org.mozilla.firefox", "Firefox", "Firefox", None),
    ("com.apple.Safari", "Safari", "Safari", Some("com.apple.Safari")),
];

/// Safari (and Protokol's own Meet window, and other apps' web views) record
/// through WebKit's GPU process
const WEBKIT_GPU: &str = "com.apple.WebKit.GPU";

/// Which browser uses the microphone, from the bundle ids of the programs
/// using it now, and the meeting's link when a window title shows it
/// (`windows`: the owning app's name and the title; titles only come with
/// the screen-recording access). Safari records through WebKit, as
/// Protokol's own Meet window and other apps' web views do, so Safari counts
/// only with a Meet title of its own and no call in Protokol's window
/// (`own_call`).
pub fn find(mic_users: &[String], windows: &[(String, String)], own_call: bool) -> Option<BrowserCall> {
    let uses = |prefix: &str| mic_users.iter().any(|b| b.starts_with(prefix));
    BROWSERS.iter().find_map(|(bundle, app, name, _)| {
        let meet: Vec<&str> = windows
            .iter()
            .filter(|(owner, title)| owner == app && links::is_meet_title(title))
            .map(|(_, t)| t.as_str())
            .collect();
        let on_mic = if *app == "Safari" { !own_call && !meet.is_empty() && uses(WEBKIT_GPU) } else { uses(bundle) };
        if !on_mic {
            return None;
        }
        let link = meet.iter().find_map(|t| links::code_in(t)).map(|code| format!("https://meet.google.com/{code}"));
        Some(BrowserCall { browser: name.to_string(), link })
    })
}

/// Whether one of the programs using the microphone is a browser at all
fn any_browser(mic_users: &[String]) -> bool {
    mic_users.iter().any(|b| b.starts_with(WEBKIT_GPU) || BROWSERS.iter().any(|(p, _, _, _)| b.starts_with(p)))
}

/// A Google Meet call in a browser now, if any
pub fn detect() -> Option<BrowserCall> {
    detect_among(&mac::mic_users())
}

/// The same, from the programs using the microphone now
fn detect_among(users: &[String]) -> Option<BrowserCall> {
    if !any_browser(users) {
        return None;
    }
    find(users, &mac::windows(), crate::meet::live::in_call())
}

/// For «Почати запис»: a Google Meet call open in a browser now
#[tauri::command]
pub async fn browser_call_state() -> Option<BrowserCall> {
    detect()
}

/// Looks every 3 s; a browser seen on the microphone twice in a row is
/// offered once, and offered again only after it has left the microphone
/// for 30 s. The reminder to close the call in the browser goes 6 s after
/// the browser leaves the microphone. Call once from `setup`.
pub fn init<R: Runtime>(app: &AppHandle<R>) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let app = app.clone();
    let _ = std::thread::Builder::new().name("browser-call".into()).spawn(move || watch(app));
}

fn watch<R: Runtime>(app: AppHandle<R>) {
    const EVERY: std::time::Duration = std::time::Duration::from_secs(3);
    let (mut seen, mut gone) = (0u8, 0u8);
    let mut offered = false;
    // The browser last written to the journal as on the microphone
    let mut noted: Option<String> = None;
    loop {
        std::thread::sleep(EVERY);
        let users = mac::mic_users();
        match detect_among(&users) {
            Some(call) => {
                gone = 0;
                seen = seen.saturating_add(1);
                if seen == 2 && noted.as_deref() != Some(call.browser.as_str()) {
                    let programs: Vec<&str> = users.iter().take(8).map(String::as_str).collect();
                    log::info!("BROWSER-CALL {} on the microphone (programs on it: {})", call.browser, programs.join(", "));
                    noted = Some(call.browser.clone());
                }
                if seen >= 2 && !offered {
                    if crate::meet::live::show_browser(&app, &call.browser, call.link.clone()) {
                        log::info!("BROWSER-CALL {}: offered to open the meeting in Protokol (Meet link {})", call.browser, if call.link.is_some() { "in its title" } else { "not seen" });
                        offered = true;
                    } else if seen == 2 {
                        log::info!("BROWSER-CALL {}: not offered while another offer is shown", call.browser);
                    }
                }
            }
            None => {
                seen = 0;
                gone = gone.saturating_add(1);
                // The call was closed in the browser: the reminder to close it goes
                if gone == 2 {
                    if let Some(browser) = noted.take() {
                        log::info!("BROWSER-CALL {browser} left the microphone");
                    }
                    crate::meet::live::dismiss_hint(&app);
                }
                if offered && gone >= 10 {
                    offered = false;
                    crate::meet::live::dismiss_browser(&app);
                }
            }
        }
    }
}

/// The meeting in a browser's tabs, for «Відкрити в Протоколі» without a
/// known link: the browser is asked by Apple Events for the addresses of its
/// Google Meet tabs (macOS asks the person once whether Protokol may control
/// that browser). Waits up to 2 min for that answer. None: refused, no such
/// tab, or a browser without Apple Events (Firefox, Opera).
pub fn meet_tab_link(browser: &str) -> Option<String> {
    let app_id = BROWSERS.iter().find(|(_, _, name, _)| *name == browser).and_then(|(_, _, _, id)| *id)?;
    let found = mac::meet_tabs(app_id, browser)?;
    pick_meet_link(&found)
}

/// The first meeting among the addresses of a browser's Meet tabs, one per
/// line, as https://meet.google.com/<code> (Meet's start page and other
/// pages are not meetings; ?authuser=… belongs to the browser's accounts)
fn pick_meet_link(tabs: &str) -> Option<String> {
    tabs.lines().filter_map(links::meet_link).find_map(|url| {
        let code = url.path_segments()?.filter(|p| !p.is_empty()).last()?.to_ascii_lowercase();
        links::is_meeting_code(&code).then(|| format!("https://meet.google.com/{code}"))
    })
}

/// The error number in osascript's message («… (-1743)»), if any
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn error_code(err: &str) -> Option<i32> {
    let end = err.rfind(')')?;
    let start = err[..end].rfind('(')?;
    err[start + 1..end].trim().parse().ok()
}

#[cfg(target_os = "macos")]
mod mac {
    //! Core Audio's process list and the window list, by their C functions
    //! (as audio/devices/lookup.rs does for devices)
    use std::ffi::c_void;
    use std::os::raw::c_char;

    #[repr(C)]
    struct Address {
        selector: u32,
        scope: u32,
        element: u32,
    }

    #[link(name = "CoreAudio", kind = "framework")]
    extern "C" {
        fn AudioObjectGetPropertyDataSize(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: *mut u32) -> i32;
        fn AudioObjectGetPropertyData(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const c_void, size: *mut u32, data: *mut c_void) -> i32;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> *const c_void;
        static kCGWindowOwnerName: *const c_void;
        static kCGWindowName: *const c_void;
        static kCGWindowLayer: *const c_void;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFArrayGetCount(array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
        fn CFDictionaryGetValue(dict: *const c_void, key: *const c_void) -> *const c_void;
        fn CFGetTypeID(object: *const c_void) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFNumberGetTypeID() -> usize;
        fn CFStringGetLength(string: *const c_void) -> isize;
        fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
        fn CFStringGetCString(string: *const c_void, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
        fn CFNumberGetValue(number: *const c_void, number_type: isize, value: *mut c_void) -> u8;
        fn CFRelease(object: *const c_void);
    }

    const fn code(c: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*c)
    }

    /// kAudioObjectSystemObject
    const SYSTEM: u32 = 1;
    const GLOBAL: u32 = code(b"glob");
    /// kAudioHardwarePropertyProcessObjectList (macOS 14.2+)
    const PROCESSES: u32 = code(b"prs#");
    /// kAudioProcessPropertyBundleID
    const BUNDLE_ID: u32 = code(b"pbid");
    /// kAudioProcessPropertyIsRunningInput
    const RUNNING_INPUT: u32 = code(b"piri");
    /// kCFStringEncodingUTF8
    const UTF8: u32 = 0x0800_0100;
    /// kCFNumberSInt32Type
    const SINT32: isize = 3;
    /// kCGWindowListOptionAll | kCGWindowListExcludeDesktopElements
    const ALL_WINDOWS: u32 = 1 << 4;

    fn address(selector: u32) -> Address {
        Address { selector, scope: GLOBAL, element: 0 }
    }

    /// The text of a CFString (None for anything else)
    fn text(object: *const c_void) -> Option<String> {
        if object.is_null() || unsafe { CFGetTypeID(object) != CFStringGetTypeID() } {
            return None;
        }
        let size = unsafe { CFStringGetMaximumSizeForEncoding(CFStringGetLength(object), UTF8) } + 1;
        if size <= 1 {
            return Some(String::new());
        }
        if size > 1 << 20 {
            return None;
        }
        let mut buffer = vec![0 as c_char; size as usize];
        if unsafe { CFStringGetCString(object, buffer.as_mut_ptr(), size, UTF8) } == 0 {
            return None;
        }
        let bytes: Vec<u8> = buffer.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
        String::from_utf8(bytes).ok()
    }

    /// The bundle ids of the programs using a microphone now
    pub fn mic_users() -> Vec<String> {
        let list = address(PROCESSES);
        let mut bytes = 0u32;
        if unsafe { AudioObjectGetPropertyDataSize(SYSTEM, &list, 0, std::ptr::null(), &mut bytes) } != 0 || bytes == 0 {
            return Vec::new();
        }
        let mut ids = vec![0u32; bytes as usize / std::mem::size_of::<u32>()];
        let mut bytes = (ids.len() * std::mem::size_of::<u32>()) as u32;
        if unsafe { AudioObjectGetPropertyData(SYSTEM, &list, 0, std::ptr::null(), &mut bytes, ids.as_mut_ptr() as *mut c_void) } != 0 {
            return Vec::new();
        }
        ids.truncate(bytes as usize / std::mem::size_of::<u32>());
        ids.into_iter()
            .filter(|&id| {
                let mut running = 0u32;
                let mut size = std::mem::size_of::<u32>() as u32;
                let status = unsafe {
                    AudioObjectGetPropertyData(id, &address(RUNNING_INPUT), 0, std::ptr::null(), &mut size, &mut running as *mut u32 as *mut c_void)
                };
                status == 0 && running != 0
            })
            .filter_map(|id| {
                let mut string: *const c_void = std::ptr::null();
                let mut size = std::mem::size_of::<*const c_void>() as u32;
                let status = unsafe {
                    AudioObjectGetPropertyData(id, &address(BUNDLE_ID), 0, std::ptr::null(), &mut size, &mut string as *mut *const c_void as *mut c_void)
                };
                if status != 0 || string.is_null() {
                    return None;
                }
                let bundle = text(string);
                unsafe { CFRelease(string) };
                bundle.filter(|b| !b.is_empty())
            })
            .collect()
    }

    /// The addresses of the Google Meet tabs of a running browser, one per
    /// line, read by Apple Events through osascript (the person's answer to
    /// macOS's question is waited for up to 2 min). The browser is never
    /// started for it.
    pub fn meet_tabs(app_id: &str, name: &str) -> Option<String> {
        use std::io::Read;
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};
        let script = format!(
            r#"if application id "{app_id}" is running then
	tell application id "{app_id}"
		set found to ""
		repeat with w in windows
			try
				repeat with t in tabs of w
					try
						set u to URL of t
						if u contains "meet.google.com" then set found to found & u & linefeed
					end try
				end repeat
			end try
		end repeat
		return found
	end tell
end if
return """#
        );
        let mut child = Command::new("/usr/bin/osascript")
            .arg("-e")
            .arg(script)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .ok()?;
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if started.elapsed() < Duration::from_secs(120) => std::thread::sleep(Duration::from_millis(150)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    log::warn!("BROWSER-CALL {name}: no answer about its tabs in 2 min");
                    return None;
                }
            }
        };
        let (mut out, mut err) = (String::new(), String::new());
        let _ = child.stdout.take()?.read_to_string(&mut out);
        let _ = child.stderr.take().map(|mut e| e.read_to_string(&mut err));
        let ms = started.elapsed().as_millis();
        if !status.success() {
            // -1743: the person did not let Protokol control the browser
            let code = super::error_code(&err);
            let why = match code {
                Some(-1743) => "control not allowed",
                Some(-600) => "not running",
                _ => "Apple Events failed",
            };
            log::info!("BROWSER-CALL {name}: tabs not read in {ms} ms ({why}, code {})", code.map_or("none".to_string(), |c| c.to_string()));
            return None;
        }
        log::info!("BROWSER-CALL {name}: {} Meet tab(s) found in {ms} ms", out.lines().filter(|l| !l.trim().is_empty()).count());
        Some(out)
    }

    /// Every ordinary window: the owning app's name and the title (titles
    /// come only with the screen-recording access)
    pub fn windows() -> Vec<(String, String)> {
        let list = unsafe { CGWindowListCopyWindowInfo(ALL_WINDOWS, 0) };
        if list.is_null() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for i in 0..unsafe { CFArrayGetCount(list) } {
            let window = unsafe { CFArrayGetValueAtIndex(list, i) };
            if window.is_null() {
                continue;
            }
            let layer = unsafe { CFDictionaryGetValue(window, kCGWindowLayer) };
            let mut level = 0i32;
            if !layer.is_null()
                && unsafe { CFGetTypeID(layer) == CFNumberGetTypeID() }
                && unsafe { CFNumberGetValue(layer, SINT32, &mut level as *mut i32 as *mut c_void) } != 0
                && level != 0
            {
                continue;
            }
            let owner = text(unsafe { CFDictionaryGetValue(window, kCGWindowOwnerName) });
            let title = text(unsafe { CFDictionaryGetValue(window, kCGWindowName) });
            if let (Some(owner), Some(title)) = (owner, title) {
                if !title.is_empty() {
                    out.push((owner, title));
                }
            }
        }
        unsafe { CFRelease(list) };
        out
    }
}

#[cfg(not(target_os = "macos"))]
mod mac {
    pub fn meet_tabs(_app_id: &str, _name: &str) -> Option<String> {
        None
    }
    pub fn mic_users() -> Vec<String> {
        Vec::new()
    }
    pub fn windows() -> Vec<(String, String)> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_apple_events_error_number_is_read() {
        assert_eq!(error_code("execution error: Not authorized to send Apple events to Google Chrome. (-1743)\n"), Some(-1743));
        assert_eq!(error_code("execution error: Application isn’t running. (-600)"), Some(-600));
        assert_eq!(error_code("something else"), None);
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn w(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn a_meet_call_in_chrome_is_seen_with_its_link() {
        let call = find(&s(&["com.google.Chrome.helper"]), &w(&[("Google Chrome", "Пошта"), ("Google Chrome", "Meet – abc-defg-hij")]), false);
        assert_eq!(call, Some(BrowserCall { browser: "Chrome".into(), link: Some("https://meet.google.com/abc-defg-hij".into()) }));
    }

    #[test]
    fn a_named_meeting_is_seen_without_a_link() {
        let call = find(&s(&["com.google.Chrome.helper"]), &w(&[("Google Chrome", "Meet – Щотижнева нарада")]), false);
        assert_eq!(call, Some(BrowserCall { browser: "Chrome".into(), link: None }));
    }

    #[test]
    fn a_browser_on_the_microphone_is_enough_without_titles() {
        // Titles come only with the screen-recording access: usually none
        assert_eq!(find(&s(&["com.google.Chrome.helper"]), &[], false), Some(BrowserCall { browser: "Chrome".into(), link: None }));
        // Another site's title says nothing against it (Meet may be another tab)
        assert_eq!(find(&s(&["com.google.Chrome.helper"]), &w(&[("Google Chrome", "Пошта")]), false), Some(BrowserCall { browser: "Chrome".into(), link: None }));
        // A Meet title in another browser than the one on the microphone gives no link
        assert_eq!(find(&s(&["com.microsoft.edgemac.helper"]), &w(&[("Google Chrome", "Meet – abc-defg-hij")]), false), Some(BrowserCall { browser: "Edge".into(), link: None }));
    }

    #[test]
    fn nothing_without_a_browser_on_the_microphone() {
        // An old Meet tab, the browser not on the microphone
        assert_eq!(find(&s(&["us.zoom.xos"]), &w(&[("Google Chrome", "Meet – abc-defg-hij")]), false), None);
        assert_eq!(find(&[], &[], false), None);
        assert!(!any_browser(&s(&["us.zoom.xos", "com.apple.FaceTime"])));
    }

    #[test]
    fn safari_counts_only_with_its_own_meet_title() {
        let users = s(&["com.apple.WebKit.GPU"]);
        let windows = w(&[("Safari", "Meet – abc-defg-hij")]);
        assert_eq!(find(&users, &windows, false).map(|c| c.browser), Some("Safari".to_string()));
        // Protokol's own Meet window records through WebKit too
        assert_eq!(find(&users, &windows, true), None);
        // WebKit on the microphone alone may be any app's web view
        assert_eq!(find(&users, &[], false), None);
    }

    #[test]
    fn the_meeting_is_picked_from_the_tabs() {
        assert_eq!(
            pick_meet_link("https://meet.google.com/landing\nhttps://meet.google.com/ABC-defg-hij?authuser=1\n"),
            Some("https://meet.google.com/abc-defg-hij".to_string())
        );
        assert_eq!(pick_meet_link("https://meet.google.com/_meet/abc-defg-hij?ijlm=1\n"), Some("https://meet.google.com/abc-defg-hij".to_string()));
        assert_eq!(pick_meet_link("https://meet.google.com/\nhttps://example.com/abc-defg-hij\n"), None);
        assert_eq!(pick_meet_link(""), None);
    }
}
