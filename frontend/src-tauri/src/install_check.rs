//! Whether this copy of the app is whole and stands where it should.
//!
//! A copy started from elsewhere may lack a part of its bundle (ffmpeg): the
//! sound of a recording is then never made into a file, and nothing on
//! screen says so. At launch the main window asks [`api_install_state`]:
//! a part missing from the bundle, a copy started outside «Програми» (it can
//! move itself there) and other copies of the app in the usual places (they
//! can go to the Trash). The recording itself tells the island when its sound
//! is not being kept (`audio::sound_kept`).

use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::{AppHandle, Runtime};

use crate::identity::{IDENTIFIER, OLD_IDENTIFIER};

const APPLICATIONS: &str = "/Applications";

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct OtherCopy {
    pub path: String,
    /// How it is shown: «~/Desktop/Протокол.app»
    pub shown: String,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct InstallState {
    /// Parts of the app missing from its bundle, in words: «збереження звуку»
    pub missing: Vec<String>,
    /// The installed app (not a test build, not a development run) started outside «Програми»
    pub outside_applications: bool,
    /// macOS runs it from a hidden copy (an app opened straight from Downloads):
    /// it cannot move itself, the person drags it
    pub translocated: bool,
    /// The folder it was started from, as shown: «~/Desktop»
    pub folder: String,
    /// A copy already in «Програми» that a move would replace
    pub replaces: Option<OtherCopy>,
    /// Other copies in «Програми», on the Desktop, in Downloads
    pub other_copies: Vec<OtherCopy>,
    pub version: String,
}

/// `…/Протокол.app` when the executable runs from a bundle
fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS" && contents.file_name()? == "Contents" && bundle.extension()? == "app").then(|| bundle.to_path_buf())
}

fn shown(path: &Path) -> String {
    let text = path.display().to_string();
    match dirs::home_dir() {
        Some(home) if text.starts_with(&*home.to_string_lossy()) => format!("~{}", &text[home.to_string_lossy().len()..]),
        _ => text,
    }
}

fn plist_value(plist: &str, key: &str) -> Option<String> {
    let rest = &plist[plist.find(&format!("<key>{key}</key>"))?..];
    let a = rest.find("<string>")? + "<string>".len();
    let b = a + rest[a..].find("</string>")?;
    let value = rest[a..b].trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// A bundle of this app: its identifier, or the one earlier builds had, under the app's own name
fn is_protokol(bundle: &Path) -> Option<OtherCopy> {
    let plist = std::fs::read_to_string(bundle.join("Contents/Info.plist")).ok()?;
    let id = plist_value(&plist, "CFBundleIdentifier")?;
    let ours = id == IDENTIFIER || (id == OLD_IDENTIFIER && bundle.file_stem().is_some_and(|s| s.to_string_lossy().starts_with("Протокол")));
    ours.then(|| OtherCopy {
        path: bundle.display().to_string(),
        shown: shown(bundle),
        version: plist_value(&plist, "CFBundleShortVersionString"),
    })
}

/// The places a person keeps an app; nothing deeper is looked through
fn usual_places() -> Vec<PathBuf> {
    let mut places = vec![PathBuf::from(APPLICATIONS)];
    if let Some(home) = dirs::home_dir() {
        for sub in ["Applications", "Desktop", "Downloads"] {
            places.push(home.join(sub));
        }
    }
    places
}

fn copies_in(places: &[PathBuf], running: &Path) -> Vec<OtherCopy> {
    let mut found = Vec::new();
    for place in places {
        let Ok(entries) = std::fs::read_dir(place) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "app") || path == running {
                continue;
            }
            if let Some(copy) = is_protokol(&path) {
                found.push(copy);
            }
        }
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

fn in_applications(bundle: &Path) -> bool {
    let home_apps = dirs::home_dir().map(|h| h.join("Applications"));
    bundle.parent().is_some_and(|p| p == Path::new(APPLICATIONS) || Some(p.to_path_buf()) == home_apps)
}

/// What a missing part costs, in words; `exe_dir` is Contents/MacOS
fn missing_parts(exe_dir: &Path, ffmpeg_found: bool) -> Vec<String> {
    let mut missing = Vec::new();
    if !ffmpeg_found {
        missing.push("збереження звуку у файл".to_string());
    }
    let helper = std::fs::read_dir(exe_dir)
        .map(|entries| entries.flatten().any(|e| e.file_name().to_string_lossy().starts_with("llama-helper")))
        .unwrap_or(false);
    if !helper {
        missing.push("створення документа".to_string());
    }
    missing
}

fn state_for(exe: &Path, version: String) -> InstallState {
    let mut state = InstallState { version, ..Default::default() };
    // A development run is no installed app
    let Some(bundle) = bundle_of(exe) else { return state };
    state.missing = missing_parts(exe.parent().unwrap_or(Path::new("/")), crate::audio::ffmpeg::find_ffmpeg_path().is_some());
    // A test build has its own identifier and stays where it was built
    if crate::identity::running() != IDENTIFIER || cfg!(debug_assertions) {
        return state;
    }
    state.folder = bundle.parent().map(shown).unwrap_or_default();
    state.translocated = bundle.to_string_lossy().contains("/AppTranslocation/");
    state.outside_applications = !in_applications(&bundle);
    let others = copies_in(&usual_places(), &bundle);
    if state.outside_applications {
        let target = Path::new(APPLICATIONS).join(bundle.file_name().unwrap_or_default());
        state.replaces = others.iter().find(|c| Path::new(&c.path) == target).cloned();
    }
    state.other_copies = others;
    state
}

/// Where this copy runs, for the journal's START line and the problem
/// report: «/Applications», «~/Desktop», «translocated», «development run»,
/// with the identifier of a test build
pub fn place() -> String {
    let Some(bundle) = std::env::current_exe().ok().as_deref().and_then(bundle_of) else { return "development run".to_string() };
    let mut text = if bundle.to_string_lossy().contains("/AppTranslocation/") {
        "translocated (started from a disk image or Downloads)".to_string()
    } else {
        bundle.parent().map(shown).unwrap_or_else(|| "?".to_string())
    };
    let identifier = crate::identity::running();
    if identifier != IDENTIFIER {
        text.push_str(&format!(", test build {identifier}"));
    }
    text
}

#[tauri::command]
pub fn api_install_state<R: Runtime>(app: AppHandle<R>) -> InstallState {
    let version = app.package_info().version.to_string();
    match std::env::current_exe() {
        Ok(exe) => {
            let state = state_for(&exe, version);
            if !state.missing.is_empty() {
                log::error!("This copy of the app lacks: {}", state.missing.join(", "));
            }
            if state.outside_applications {
                log::warn!("The app runs outside «Програми» (translocated: {}); other copies: {}", state.translocated, state.other_copies.len());
            }
            state
        }
        Err(_) => InstallState { version, ..Default::default() },
    }
}

/// Puts a file or folder in the Trash, where it can be taken back from
#[cfg(target_os = "macos")]
pub(crate) fn to_trash(path: &Path) -> Result<(), String> {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    let text = std::ffi::CString::new(path.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
    objc2::rc::autoreleasepool(|_| unsafe {
        let string_class = AnyClass::get(c"NSString").ok_or("NSString")?;
        let url_class = AnyClass::get(c"NSURL").ok_or("NSURL")?;
        let manager_class = AnyClass::get(c"NSFileManager").ok_or("NSFileManager")?;
        let s: *mut AnyObject = msg_send![string_class, stringWithUTF8String: text.as_ptr()];
        let url: *mut AnyObject = msg_send![url_class, fileURLWithPath: s];
        let manager: *mut AnyObject = msg_send![manager_class, defaultManager];
        let mut err: *mut AnyObject = std::ptr::null_mut();
        let ok: bool = msg_send![manager, trashItemAtURL: url, resultingItemURL: std::ptr::null_mut::<*mut AnyObject>(), error: &mut err];
        if ok {
            Ok(())
        } else {
            Err(format!("{} не переміщено в Кошик", shown(path)))
        }
    })
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn to_trash(path: &Path) -> Result<(), String> {
    Err(format!("{} не переміщено в Кошик", shown(path)))
}

/// Moves the running copy into «Програми» (a copy already there goes to the
/// Trash first), starts it from there and quits. Not while recording.
#[tauri::command]
pub async fn api_move_to_applications<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    if crate::audio::recording_commands::is_recording().await {
        return Err("Під час запису програму не можна перемістити.".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let state = state_for(&exe, String::new());
    let bundle = bundle_of(&exe).ok_or("Програма запущена не з пакета .app")?;
    if !state.outside_applications || state.translocated {
        return Err("Цю копію не можна перемістити самостійно: перетягніть Протокол у папку «Програми» у Finder.".into());
    }
    let target = Path::new(APPLICATIONS).join(bundle.file_name().ok_or("Немає назви програми")?);
    if target.exists() {
        to_trash(&target)?;
    }
    let copied = std::process::Command::new("/usr/bin/ditto").arg(&bundle).arg(&target).output().map_err(|e| e.to_string())?;
    if !copied.status.success() {
        log::error!("ditto into «Програми» failed: {}", String::from_utf8_lossy(&copied.stderr).trim());
        let _ = std::fs::remove_dir_all(&target);
        return Err("Не вдалося скопіювати Протокол у «Програми». Перетягніть його туди у Finder.".into());
    }
    if let Err(e) = to_trash(&bundle) {
        log::warn!("The old copy stays where it was: {e}");
    }
    log::info!("The app moved into «Програми»; starting it from there");
    // The new copy starts once this one has quit (one copy runs at a time)
    let pid = std::process::id().to_string();
    std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("while kill -0 \"$1\" 2>/dev/null; do sleep 0.2; done; /usr/bin/open \"$2\"")
        .arg("sh")
        .arg(&pid)
        .arg(&target)
        .spawn()
        .map_err(|e| e.to_string())?;
    app.exit(0);
    Ok(())
}

/// Puts another copy of the app in the Trash: only one found by [`api_install_state`]
#[tauri::command]
pub fn api_trash_other_copy(path: String) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let state = state_for(&exe, String::new());
    if !state.other_copies.iter().any(|c| c.path == path) {
        return Err("Цю копію Протоколу не знайдено.".into());
    }
    to_trash(Path::new(&path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(dir: &Path, name: &str, id: &str, version: &str) -> PathBuf {
        let app = dir.join(name);
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(
            app.join("Contents/Info.plist"),
            format!("<plist><dict><key>CFBundleIdentifier</key><string>{id}</string><key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>"),
        )
        .unwrap();
        app
    }

    #[test]
    fn the_bundle_is_found_from_its_executable() {
        assert_eq!(bundle_of(Path::new("/Applications/Протокол.app/Contents/MacOS/protokol")), Some(PathBuf::from("/Applications/Протокол.app")));
        assert_eq!(bundle_of(Path::new("/home/x/target/debug/protokol")), None);
    }

    #[test]
    fn copies_of_this_app_are_found_and_others_are_not() {
        let dir = tempfile::tempdir().unwrap();
        let running = bundle(dir.path(), "Протокол.app", IDENTIFIER, "0.4.12");
        bundle(dir.path(), "Протокол 2.app", IDENTIFIER, "0.4.9");
        bundle(dir.path(), "Протокол старий.app", OLD_IDENTIFIER, "0.3.10");
        bundle(dir.path(), "Meetily.app", OLD_IDENTIFIER, "0.0.5");
        bundle(dir.path(), "Notes.app", "com.apple.Notes", "4.0");
        let found = copies_in(&[dir.path().to_path_buf()], &running);
        let versions: Vec<_> = found.iter().map(|c| c.version.clone().unwrap()).collect();
        assert_eq!(versions, vec!["0.4.9", "0.3.10"]);
    }

    #[test]
    fn a_missing_part_is_named_by_what_it_does() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(missing_parts(dir.path(), false), vec!["збереження звуку у файл", "створення документа"]);
        std::fs::write(dir.path().join("llama-helper"), b"").unwrap();
        assert!(missing_parts(dir.path(), true).is_empty());
    }

    #[test]
    fn only_the_two_folders_of_applications_count() {
        assert!(in_applications(Path::new("/Applications/Протокол.app")));
        assert!(!in_applications(Path::new("/Users/x/Desktop/Протокол.app")));
        assert!(!in_applications(Path::new("/Applications/Old/Протокол.app")));
    }
}
