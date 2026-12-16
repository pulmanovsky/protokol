//! Window corners as in Apple's own apps.
//!
//! macOS gives a window with a unified toolbar the corner that goes with a
//! sidebar (Mail, Finder, Notes) and a window with a bare title bar a smaller
//! one (also Apple's settings windows). Protokol draws its own bars in the
//! web page, so the main window gets an empty native toolbar: nothing is drawn
//! in it, but the window takes the sidebar corner, and the sidebar panel
//! inset 8 pt inside it is drawn concentric with it (globals.css
//! --window-radius, set from [`window_shape`]). AppKit puts the window
//! buttons 26 pt down, 19 pt in; the page's top row has its controls on the
//! line 38, so the buttons are moved there ([`keep_window_buttons`]).
//!
//! The corner differs by macOS version (measured on real windows):
//! macOS 26.6 gives 26 pt, macOS 27.2 gives 16 pt. The app asks AppKit for
//! the main window's own corner (private `_cornerRadius`, guarded) and falls
//! back to that table.
//!
//! The sidebar follows the system too: on macOS 26 Apple's sidebars float,
//! inset 8 pt; on macOS 27 they run edge to edge with a thin line (Finder and
//! AppKit's own sidebar, measured on 27.2.1). The page draws whichever this
//! macOS uses ([`window_shape`]). On macOS 27 the glass under the page's
//! sidebar is the system's own ([`sidebar_glass`]).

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
        hide_toolbar_in_full_screen(ns_window as usize);
        keep_window_buttons(ns_window as usize);
        if matches!(kind, Kind::Main) && flush_sidebar_for(macos_major()) {
            sidebar_glass(ns_window as usize);
        }
    });
}

/// How much of the window's ordinary colour lies under the sidebar's glass:
/// 1 is what Apple's own windows have, 0 a clear window. With 0.3 the colours
/// behind the window show well and the sidebar's text still reads (contrast
/// 4.5 and more over bright and dark pictures).
#[cfg(target_os = "macos")]
const UNDER_GLASS: f64 = 0.3;

/// The sidebar's split item, kept for its width (main thread only)
#[cfg(target_os = "macos")]
static GLASS_ITEM: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// macOS 27: the system's own sidebar glass under the page. AppKit gives it
/// only to the sidebar of a split view (the older sidebar material has no
/// colour of what is behind, a glass view of our own is not the sidebar's),
/// so an empty split view lies under the page in place of that material. The
/// page covers all of it but the sidebar (globals.css .window-backdrop).
#[cfg(target_os = "macos")]
fn sidebar_glass(window: usize) {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_foundation::NSRect;
    unsafe {
        let ns_window = window as *mut AnyObject;
        let page: *mut AnyObject = msg_send![ns_window, contentView];
        let (Some(split_class), Some(item_class), Some(controller_class), Some(view_class), Some(old_class)) = (
            AnyClass::get(c"NSSplitViewController"),
            AnyClass::get(c"NSSplitViewItem"),
            AnyClass::get(c"NSViewController"),
            AnyClass::get(c"NSView"),
            AnyClass::get(c"NSVisualEffectView"),
        ) else {
            return;
        };
        let Some(colour) = under_glass_colour() else { return };
        if page.is_null() || GLASS_ITEM.load(std::sync::atomic::Ordering::Relaxed) != 0 {
            return;
        }
        let empty = || -> *mut AnyObject {
            let controller: *mut AnyObject = msg_send![controller_class, new];
            let view: *mut AnyObject = msg_send![view_class, new];
            let _: () = msg_send![controller, setView: view];
            controller
        };
        // Made once and kept as long as the app, like the window itself
        let split: *mut AnyObject = msg_send![split_class, new];
        let sidebar: *mut AnyObject = msg_send![item_class, sidebarWithViewController: empty()];
        let content: *mut AnyObject = msg_send![item_class, splitViewItemWithViewController: empty()];
        let _: () = msg_send![sidebar, setCanCollapse: Bool::NO];
        let _: () = msg_send![split, addSplitViewItem: sidebar];
        let _: () = msg_send![split, addSplitViewItem: content];
        GLASS_ITEM.store(sidebar as usize, std::sync::atomic::Ordering::Relaxed);
        set_glass_width(SIDEBAR_WIDTH);

        // The old material (tauri.conf.json windowEffects, still used on macOS 26)
        let subviews: *mut AnyObject = msg_send![page, subviews];
        let subviews: *mut AnyObject = msg_send![subviews, copy];
        let count: usize = msg_send![subviews, count];
        for i in 0..count {
            let view: *mut AnyObject = msg_send![subviews, objectAtIndex: i];
            let old: Bool = msg_send![view, isKindOfClass: old_class];
            if old.as_bool() {
                let _: () = msg_send![view, removeFromSuperview];
            }
        }
        let _: () = msg_send![subviews, release];

        let view: *mut AnyObject = msg_send![split, view];
        let bounds: NSRect = msg_send![page, bounds];
        const WIDTH_AND_HEIGHT: usize = 2 | 16;
        let none: *mut AnyObject = std::ptr::null_mut();
        let _: () = msg_send![view, setFrame: bounds];
        let _: () = msg_send![view, setAutoresizingMask: WIDTH_AND_HEIGHT];
        let _: () = msg_send![page, addSubview: view, positioned: -1isize, relativeTo: none];
        let _: () = msg_send![ns_window, setOpaque: Bool::NO];
        let _: () = msg_send![ns_window, setBackgroundColor: colour];
        log::info!("Sidebar: system glass, {UNDER_GLASS} of the window colour under it");
    }
}

/// The window's ordinary colour, partly clear. A colour with an alpha is
/// fixed to the theme it is made in, so this one is made again by AppKit for
/// every theme it is drawn in.
#[cfg(target_os = "macos")]
unsafe fn under_glass_colour() -> Option<*mut objc2::runtime::AnyObject> {
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    let colour_class = AnyClass::get(c"NSColor")?;
    let space_class = AnyClass::get(c"NSColorSpace")?;
    let provider = RcBlock::new(move |appearance: *mut AnyObject| -> *mut AnyObject {
        let made = std::rc::Rc::new(std::cell::Cell::new(std::ptr::null_mut::<AnyObject>()));
        let out = made.clone();
        let make = RcBlock::new(move || unsafe {
            let base: *mut AnyObject = msg_send![colour_class, windowBackgroundColor];
            let srgb: *mut AnyObject = msg_send![space_class, sRGBColorSpace];
            let fixed: *mut AnyObject = msg_send![base, colorUsingColorSpace: srgb];
            let base = if fixed.is_null() { base } else { fixed };
            let clear: *mut AnyObject = msg_send![base, colorWithAlphaComponent: UNDER_GLASS];
            out.set(clear);
        });
        unsafe {
            let _: () = msg_send![appearance, performAsCurrentDrawingAppearance: &*make];
        }
        made.get()
    });
    let none: *mut AnyObject = std::ptr::null_mut();
    let colour: *mut AnyObject = msg_send![colour_class, colorWithName: none, dynamicProvider: &*provider];
    if colour.is_null() { None } else { Some(colour) }
}

/// The sidebar's standard width, until the page tells its own
/// (lib/sidebarWidth.ts SIDEBAR_DEFAULT)
#[cfg(target_os = "macos")]
const SIDEBAR_WIDTH: f64 = 212.0;

/// Main thread only
#[cfg(target_os = "macos")]
fn set_glass_width(width: f64) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    let item = GLASS_ITEM.load(std::sync::atomic::Ordering::Relaxed) as *mut AnyObject;
    if item.is_null() {
        return;
    }
    unsafe {
        // The narrowest may not be above the widest, also on the way
        let _: () = msg_send![item, setMinimumThickness: 1.0f64];
        let _: () = msg_send![item, setMaximumThickness: width];
        let _: () = msg_send![item, setMinimumThickness: width];
    }
}

/// A width the page may ask for: the narrowed sidebar is 100, the widest 320
fn glass_width(asked: f64) -> Option<f64> {
    (asked.is_finite() && asked > 0.0).then(|| asked.clamp(40.0, 400.0))
}

/// The page's sidebar has this width now (lib/sidebarGlass.ts). Nothing to
/// do before macOS 27.
#[tauri::command]
pub fn sidebar_glass_width<R: Runtime>(app: tauri::AppHandle<R>, width: f64) {
    #[cfg(target_os = "macos")]
    if let Some(width) = glass_width(width) {
        let _ = app.run_on_main_thread(move || set_glass_width(width));
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, glass_width(width));
}

/// On the full screen the empty toolbar is put away and comes back on the
/// way out. AppKit moves a window's toolbar into a strip of its own over the
/// top of a full-screen window and paints that strip, so the empty toolbar
/// covered the page's top row and the top of the sidebar with a blank band.
/// It comes back once the window is out of full screen: during the exit
/// AppKit ignores the change (measured on macOS 27.2.1).
/// Without it the full-screen window is the page alone, and the window
/// buttons slide in over it with the menu bar, as in Apple's apps.
#[cfg(target_os = "macos")]
fn hide_toolbar_in_full_screen(window: usize) {
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use std::ptr::NonNull;
    unsafe {
        let (Some(center_class), Some(queue_class), Some(string_class)) =
            (AnyClass::get(c"NSNotificationCenter"), AnyClass::get(c"NSOperationQueue"), AnyClass::get(c"NSString"))
        else {
            return;
        };
        let center: *mut AnyObject = msg_send![center_class, defaultCenter];
        let queue: *mut AnyObject = msg_send![queue_class, mainQueue];
        let ns_window = window as *mut AnyObject;
        for (name, visible) in [(c"NSWindowWillEnterFullScreenNotification", false), (c"NSWindowDidExitFullScreenNotification", true)] {
            let name: *mut AnyObject = msg_send![string_class, stringWithUTF8String: name.as_ptr()];
            let block = RcBlock::new(move |_note: NonNull<AnyObject>| {
                let ns_window = window as *mut AnyObject;
                let toolbar: *mut AnyObject = msg_send![ns_window, toolbar];
                if !toolbar.is_null() {
                    let _: () = msg_send![toolbar, setVisible: Bool::new(visible)];
                }
                log::info!("Full screen: toolbar {}", if visible { "back" } else { "put away" });
            });
            // The centre keeps its own copy of the block; the window lives as long as the app
            let _: *mut AnyObject = msg_send![center, addObserverForName: name, object: ns_window, queue: queue, usingBlock: &*block];
        }
    }
}

/// The close button's left edge and the line the window buttons' centres are
/// on, in points from the window's left and top edges: the line of the top
/// row's controls (globals.css .page-toolbar, 36 pt controls 20 pt down)
#[cfg(target_os = "macos")]
const BUTTONS_X: f64 = 20.0;
#[cfg(target_os = "macos")]
const BUTTONS_LINE: f64 = 38.0;

/// How high the title bar's strip must be (it hangs from the window's top)
/// for a button `bottom` over the strip's bottom to have its centre `line`
/// under the window's top
fn strip_height(line: f64, bottom: f64, button_height: f64) -> f64 {
    line + bottom + button_height / 2.0
}

/// Puts the window buttons on the line of the page's controls and keeps them
/// there: the strip of the title bar (empty, drawn clear) is made higher, and
/// the buttons, at their height over its bottom, come down with it.
///
/// AppKit lays the strip and the buttons out again on a resize, a new title
/// and after full screen, back to 26 pt. Moved during that layout they do
/// not settle (AppKit counts its next step from where it finds them), so they
/// are moved after it and before the window is drawn: in the drawing of a
/// 1 pt clear view of our own, asked to draw whenever AppKit moves them.
///
/// Tauri's `trafficLightPosition` works the same way but only when the page's
/// view happens to draw, and for a fixed height of the buttons in the strip:
/// with the unified toolbar (20, 31) put their centre 5 pt under the window's
/// top, and a new window title brought them back to 26.
#[cfg(target_os = "macos")]
fn keep_window_buttons(window: usize) {
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    use std::ptr::NonNull;
    unsafe {
        let ns_window = window as *mut AnyObject;
        // The toolbar was set a moment ago: AppKit's own places for it first
        let _: () = msg_send![ns_window, layoutIfNeeded];
        let Some((strip, buttons)) = title_bar(window) else { return };
        let (Some(center_class), Some(string_class), Some(view_class)) =
            (AnyClass::get(c"NSNotificationCenter"), AnyClass::get(c"NSString"), buttons_view_class())
        else {
            return;
        };
        let page: *mut AnyObject = msg_send![ns_window, contentView];
        if page.is_null() {
            return;
        }
        let frames: [NSRect; 2] = [msg_send![buttons[0], frame], msg_send![buttons[1], frame]];
        if APPKIT_PLACE.set((frames[0].origin.y, frames[1].origin.x - frames[0].origin.x)).is_err() {
            return;
        }
        let view: *mut AnyObject = msg_send![view_class, alloc];
        let view: *mut AnyObject = msg_send![view, initWithFrame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0))];
        // Under the page, so it takes no clicks; the window keeps it
        let none: *mut AnyObject = std::ptr::null_mut();
        let _: () = msg_send![page, addSubview: view, positioned: -1isize, relativeTo: none];
        let _: () = msg_send![view, release];
        place_window_buttons(window);

        let center: *mut AnyObject = msg_send![center_class, defaultCenter];
        let name: *mut AnyObject = msg_send![string_class, stringWithUTF8String: c"NSViewFrameDidChangeNotification".as_ptr()];
        let view = view as usize;
        for moved in [strip, buttons[0], buttons[1], buttons[2]] {
            let _: () = msg_send![moved, setPostsFrameChangedNotifications: Bool::YES];
            let block = RcBlock::new(move |_note: NonNull<AnyObject>| {
                let _: () = msg_send![view as *mut AnyObject, setNeedsDisplay: Bool::YES];
            });
            // No queue: called at once, on the main thread, where AppKit lays
            // out. Our own move asks for one more drawing, which moves nothing
            let _: *mut AnyObject = msg_send![center, addObserverForName: name, object: moved, queue: none, usingBlock: &*block];
        }
    }
}

/// AppKit's own place of the buttons: the close button's bottom over the
/// strip's bottom (33 on macOS 27) and the step between the buttons (23)
#[cfg(target_os = "macos")]
static APPKIT_PLACE: std::sync::OnceLock<(f64, f64)> = std::sync::OnceLock::new();

/// The view whose drawing puts the buttons in place
#[cfg(target_os = "macos")]
fn buttons_view_class() -> Option<&'static objc2::runtime::AnyClass> {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, ClassBuilder, Sel};
    use objc2_foundation::NSRect;
    unsafe extern "C-unwind" fn draw(this: *mut AnyObject, _: Sel, _: NSRect) {
        let window: *mut AnyObject = unsafe { msg_send![this, window] };
        if !window.is_null() {
            place_window_buttons(window as usize);
        }
    }
    let mut class = ClassBuilder::new(c"ProtokolWindowButtons", AnyClass::get(c"NSView")?)?;
    unsafe { class.add_method(objc2::sel!(drawRect:), draw as unsafe extern "C-unwind" fn(_, _, _)) };
    Some(class.register())
}

/// The title bar's strip and the three buttons, while they are in the window
/// itself (on the full screen AppKit keeps them in a strip of its own)
#[cfg(target_os = "macos")]
unsafe fn title_bar(window: usize) -> Option<(*mut objc2::runtime::AnyObject, [*mut objc2::runtime::AnyObject; 3])> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    const FULL_SCREEN: usize = 1 << 14;
    let ns_window = window as *mut AnyObject;
    let style: usize = msg_send![ns_window, styleMask];
    if style & FULL_SCREEN != 0 {
        return None;
    }
    let button = |i: usize| -> *mut AnyObject { msg_send![ns_window, standardWindowButton: i] };
    let buttons = [button(0), button(1), button(2)];
    if buttons.iter().any(|b| b.is_null()) {
        return None;
    }
    let home: *mut AnyObject = msg_send![buttons[0], window];
    let bar: *mut AnyObject = msg_send![buttons[0], superview];
    if home != ns_window || bar.is_null() {
        return None;
    }
    let strip: *mut AnyObject = msg_send![bar, superview];
    if strip.is_null() { None } else { Some((strip, buttons)) }
}

#[cfg(target_os = "macos")]
fn place_window_buttons(window: usize) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use objc2_foundation::{NSPoint, NSRect};
    unsafe {
        let (Some((strip, buttons)), Some(&(bottom, step))) = (title_bar(window), APPKIT_PLACE.get()) else { return };
        let window_frame: NSRect = msg_send![window as *mut AnyObject, frame];
        let close: NSRect = msg_send![buttons[0], frame];
        let mut to: NSRect = msg_send![strip, frame];
        let height = strip_height(BUTTONS_LINE, bottom, close.size.height);
        let y = window_frame.size.height - height;
        if to.size.height != height || to.origin.y != y {
            to.size.height = height;
            to.origin.y = y;
            let _: () = msg_send![strip, setFrame: to];
        }
        for (i, button) in buttons.into_iter().enumerate() {
            let x = BUTTONS_X + i as f64 * step;
            let now: NSRect = msg_send![button, frame];
            if now.origin.x != x || now.origin.y != bottom {
                let _: () = msg_send![button, setFrameOrigin: NSPoint::new(x, bottom)];
            }
        }
    }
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
    use super::{flush_sidebar_for, glass_width, main_corner_for, plausible, strip_height};

    #[test]
    fn buttons_stand_on_the_line_of_the_controls() {
        // macOS 27, unified toolbar: 14 pt buttons 33 pt over the strip's bottom
        assert_eq!(strip_height(26.0, 33.0, 14.0), 66.0); // AppKit's own
        assert_eq!(strip_height(38.0, 33.0, 14.0), 78.0);
    }

    #[test]
    fn corner_follows_macos_version() {
        assert_eq!(main_corner_for(26), 26.0);
        assert_eq!(main_corner_for(27), 16.0);
        assert_eq!(main_corner_for(28), 16.0);
        assert_eq!(main_corner_for(15), 10.0);
    }

    #[test]
    fn the_glass_takes_only_a_sane_width() {
        assert_eq!(glass_width(212.0), Some(212.0));
        assert_eq!(glass_width(100.0), Some(100.0));
        assert_eq!(glass_width(5000.0), Some(400.0));
        assert_eq!(glass_width(0.0), None);
        assert_eq!(glass_width(f64::NAN), None);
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
