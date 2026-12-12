//! Window corners as in Apple's own apps.
//!
//! macOS gives a window with a unified toolbar the corner that goes with a
//! sidebar (Mail, Finder, Notes) and a window with a bare title bar a smaller
//! one (also Apple's settings windows). Protokol draws its own bars in the
//! web page, so the main window gets an empty native toolbar: nothing is drawn
//! in it, but the window takes the sidebar corner, and the sidebar panel
//! inset 8 pt inside it is drawn concentric with it (globals.css
//! --window-radius, set from [`window_shape`]). The window buttons
//! sit 26 pt down, 19 pt in.
//!
//! The corner differs by macOS version (measured on real windows):
//! macOS 26.6 gives 26 pt, macOS 27.2 gives 16 pt. The app asks AppKit for
//! the main window's own corner (private `_cornerRadius`, guarded) and falls
//! back to that table.
//!
//! The sidebar follows the system too: on macOS 26 Apple's sidebars float,
//! inset 8 pt; on macOS 27 they run edge to edge with a thin line (Finder and
//! AppKit's own sidebar, measured on 27.2.1). The page draws whichever this
//! macOS uses ([`window_shape`]).

use tauri::{Runtime, WebviewWindow};

/// What the window is, as AppKit's toolbar styles name it
#[derive(Clone, Copy)]
pub enum Kind {
    /// The main window: sidebar and content (NSWindowToolbarStyleUnified)
    Main,
    /// A settings window with tabs (NSWindowToolbarStylePreference). Not
    /// used: on macOS 26.6 it keeps the small corner and moves the window
    /// buttons 44 pt down
    #[allow(dead_code)]
    Settings,
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)] // objc's msg_send! asks for cfg(cargo-clippy)
pub fn apply<R: Runtime>(window: &WebviewWindow<R>, kind: Kind) {
    use objc::runtime::{Class, Object};
    use objc::{msg_send, sel, sel_impl};
    let Ok(ns_window) = window.ns_window() else { return };
    let ptr = ns_window as usize;
    let style: i64 = match kind {
        Kind::Main => 3,
        Kind::Settings => 2,
    };
    let _ = window.run_on_main_thread(move || unsafe {
        let ns_window = ptr as *mut Object;
        let existing: *mut Object = msg_send![ns_window, toolbar];
        if !existing.is_null() {
            return;
        }
        let Some(toolbar_class) = Class::get("NSToolbar") else { return };
        let Some(string_class) = Class::get("NSString") else { return };
        let name: *mut Object = msg_send![string_class, stringWithUTF8String: c"protokol".as_ptr()];
        let toolbar: *mut Object = msg_send![toolbar_class, alloc];
        let toolbar: *mut Object = msg_send![toolbar, initWithIdentifier: name];
        if toolbar.is_null() {
            return;
        }
        let _: () = msg_send![toolbar, setShowsBaselineSeparator: false];
        let _: () = msg_send![toolbar, setAllowsUserCustomization: false];
        let _: () = msg_send![ns_window, setToolbar: toolbar];
        let _: () = msg_send![toolbar, release];
        let has_style: objc::runtime::BOOL = msg_send![ns_window, respondsToSelector: sel!(setToolbarStyle:)];
        if has_style != objc::runtime::NO {
            let _: () = msg_send![ns_window, setToolbarStyle: style];
        }
        // The page draws its own bars: AppKit adds no title and no line under it
        let _: () = msg_send![ns_window, setTitleVisibility: 1i64];
        let _: () = msg_send![ns_window, setTitlebarAppearsTransparent: true];
    });
}

#[cfg(not(target_os = "macos"))]
pub fn apply<R: Runtime>(_window: &WebviewWindow<R>, _kind: Kind) {}

/// The main window's corner, in points, for a macOS major version
/// (unified toolbar). Measured: 26.6.2 → 26, 27.2.1 → 16. Before 26 the
/// windows had the old small corner.
pub fn main_corner_for(major: i64) -> f64 {
    match major {
        m if m >= 27 => 16.0,
        26 => 26.0,
        _ => 10.0,
    }
}

/// macOS major version (NSProcessInfo), 0 elsewhere
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
fn macos_major() -> i64 {
    use objc::runtime::{Class, Object};
    use objc::{msg_send, sel, sel_impl};
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct OsVersion {
        major: isize,
        minor: isize,
        patch: isize,
    }
    static MAJOR: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *MAJOR.get_or_init(|| unsafe {
        let Some(class) = Class::get("NSProcessInfo") else { return 0 };
        let info: *mut Object = msg_send![class, processInfo];
        if info.is_null() {
            return 0;
        }
        let v: OsVersion = msg_send![info, operatingSystemVersion];
        let _ = (v.minor, v.patch);
        v.major as i64
    })
}

#[cfg(not(target_os = "macos"))]
fn macos_major() -> i64 {
    0
}

/// A corner AppKit reports is used only in this range
fn plausible(r: f64) -> bool {
    (4.0..=40.0).contains(&r)
}

/// The main window's corner as AppKit draws it (private `_cornerRadius` on
/// the window, answered on macOS 26 and 27), read on the main thread
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
async fn read_main_corner<R: Runtime>(app: &tauri::AppHandle<R>) -> Option<f64> {
    use objc::runtime::Object;
    use objc::{msg_send, sel, sel_impl};
    use tauri::Manager;
    let window = app.get_webview_window("main")?;
    let ptr = window.ns_window().ok()? as usize;
    let (tx, rx) = tokio::sync::oneshot::channel::<Option<f64>>();
    window
        .run_on_main_thread(move || unsafe {
            let ns_window = ptr as *mut Object;
            let responds: objc::runtime::BOOL = msg_send![ns_window, respondsToSelector: sel!(_cornerRadius)];
            let r = if responds != objc::runtime::NO {
                let r: f64 = msg_send![ns_window, _cornerRadius];
                Some(r)
            } else {
                None
            };
            let _ = tx.send(r);
        })
        .ok()?;
    tokio::time::timeout(std::time::Duration::from_secs(2), rx).await.ok()?.ok()?
}

#[cfg(not(target_os = "macos"))]
async fn read_main_corner<R: Runtime>(_app: &tauri::AppHandle<R>) -> Option<f64> {
    None
}

/// Whether this macOS draws sidebars edge to edge (27 and later) rather than
/// as a floating panel (26)
pub fn flush_sidebar_for(major: i64) -> bool {
    major >= 27
}

/// What the page needs to draw the sidebar as this macOS does
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowShape {
    /// The main window's corner, in points
    radius: f64,
    /// Sidebar edge to edge with a thin line (macOS 27) instead of a panel
    flush_sidebar: bool,
}

/// The main window's corner and sidebar style (asked by both windows; always
/// the main window's corner)
#[tauri::command]
pub async fn window_shape<R: Runtime>(app: tauri::AppHandle<R>) -> Result<WindowShape, String> {
    let major = macos_major();
    let reported = read_main_corner(&app).await;
    let radius = match reported {
        Some(r) if plausible(r) => r,
        _ => main_corner_for(major),
    };
    let flush_sidebar = flush_sidebar_for(major);
    log::info!(
        "Window shape: macOS {major}, corner {radius} pt ({}), sidebar {}",
        match reported {
            Some(r) if plausible(r) => "from AppKit".to_string(),
            Some(r) => format!("table; AppKit said {r}"),
            None => "table".to_string(),
        },
        if flush_sidebar { "edge to edge" } else { "floating" }
    );
    Ok(WindowShape { radius, flush_sidebar })
}

#[cfg(test)]
mod tests {
    use super::{flush_sidebar_for, main_corner_for, plausible};

    #[test]
    fn corner_follows_macos_version() {
        assert_eq!(main_corner_for(26), 26.0);
        assert_eq!(main_corner_for(27), 16.0);
        assert_eq!(main_corner_for(28), 16.0);
        assert_eq!(main_corner_for(15), 10.0);
    }

    #[test]
    fn sidebar_runs_edge_to_edge_from_macos_27() {
        assert!(!flush_sidebar_for(26));
        assert!(flush_sidebar_for(27));
        assert!(flush_sidebar_for(28));
        assert!(!flush_sidebar_for(0));
    }

    #[test]
    fn odd_reported_corners_are_not_used() {
        assert!(plausible(16.0) && plausible(26.0));
        assert!(!plausible(0.0) && !plausible(f64::NAN) && !plausible(120.0));
    }
}
