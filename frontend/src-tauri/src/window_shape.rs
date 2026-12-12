//! Window corners as in Apple's own apps on macOS 26.
//!
//! macOS 26 gives a window with a unified toolbar the large corner (26 pt:
//! Mail, Finder, Notes) and a window with a bare title bar a small one
//! (16 pt, also Apple's settings windows). Protokol draws its own bars in the
//! web page, so the main window gets an empty native toolbar: nothing is drawn
//! in it, but the window takes the corner that goes with a sidebar, and the
//! sidebar panel inset 8 pt inside it is concentric (globals.css
//! --sidebar-radius 18). The window buttons then sit 26 pt down, 19 pt in.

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
