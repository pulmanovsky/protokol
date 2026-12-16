//! The macOS menu bar, in Ukrainian and in the order Mac apps have: the
//! app's own menu (About, Check for Updates, Settings ⌘,, Hide, Quit), File,
//! Edit (the system's own Undo/Redo/Cut/Copy/Paste, so they work in every text
//! field and ⌘Z still reaches the transcript's history), Recording (as Music's
//! Controls), View, Window and Help. The app's name is declined as Apple does
//! («Вийти з Нотаток»): «Сховати Протокол», «Вийти з Протоколу».

use std::sync::Mutex;

use tauri::menu::{Menu, MenuId, MenuItemBuilder, MenuItemKind, PredefinedMenuItem, SubmenuBuilder};
use tauri::{AppHandle, Manager, Runtime};

const WINDOW_MENU: &str = "menu_window";
const MEET_WINDOW_ITEM: &str = "menu_window_meet";
const MAIN_WINDOW_ITEM: &str = "menu_window_main";
/// The separator above «Google Meet» in «Вікно», while the Meet window is open
static MEET_SEPARATOR: Mutex<Option<MenuId>> = Mutex::new(None);

pub fn build<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<Menu<R>> {
    let item = |id: &str, text: &str, key: Option<&str>| {
        let b = MenuItemBuilder::with_id(id, text);
        match key {
            Some(k) => b.accelerator(k).build(app),
            None => b.build(app),
        }
    };
    let app_menu = SubmenuBuilder::new(app, "Протокол")
        .item(&item("menu_about", "Про Протокол", None)?)
        .item(&item("menu_check_updates", "Перевірити оновлення…", None)?)
        .separator()
        .item(&item("menu_settings", "Налаштування…", Some("CmdOrCtrl+,"))?)
        .separator()
        .item(&PredefinedMenuItem::services(app, Some("Служби"))?)
        .separator()
        .item(&PredefinedMenuItem::hide(app, Some("Сховати Протокол"))?)
        .item(&PredefinedMenuItem::hide_others(app, Some("Сховати інші"))?)
        .item(&PredefinedMenuItem::show_all(app, Some("Показати всі"))?)
        .separator()
        .item(&PredefinedMenuItem::quit(app, Some("Вийти з Протоколу"))?)
        .build()?;
    let file = SubmenuBuilder::new(app, "Файл")
        .item(&item("menu_import", "Імпортувати аудіо…", Some("CmdOrCtrl+O"))?)
        .separator()
        .item(&item("menu_export", "Експортувати документ…", Some("CmdOrCtrl+Shift+E"))?)
        .separator()
        .item(&PredefinedMenuItem::close_window(app, Some("Закрити вікно"))?)
        .build()?;
    let edit = SubmenuBuilder::new(app, "Правка")
        .item(&PredefinedMenuItem::undo(app, Some("Скасувати"))?)
        .item(&PredefinedMenuItem::redo(app, Some("Повторити"))?)
        .separator()
        .item(&PredefinedMenuItem::cut(app, Some("Вирізати"))?)
        .item(&PredefinedMenuItem::copy(app, Some("Копіювати"))?)
        .item(&PredefinedMenuItem::paste(app, Some("Вставити"))?)
        .item(&PredefinedMenuItem::select_all(app, Some("Вибрати все"))?)
        .separator()
        .item(&item("menu_find", "Знайти…", Some("CmdOrCtrl+F"))?)
        .build()?;
    let recording = SubmenuBuilder::new(app, "Запис")
        .item(&item("menu_record_new", "Новий запис", Some("CmdOrCtrl+N"))?)
        .item(&item("menu_record_pause", "Пауза або продовження", None)?)
        .item(&item("menu_record_stop", "Завершити запис", None)?)
        .separator()
        .item(&item("menu_mic", "Вимкнути або увімкнути мікрофон", Some("CmdOrCtrl+Shift+M"))?)
        .separator()
        .item(&item("menu_meet", "Відкрити Google Meet", Some("CmdOrCtrl+Shift+G"))?)
        .build()?;
    let view = SubmenuBuilder::new(app, "Вигляд")
        .item(&item("menu_sidebar", "Показати або сховати бічну панель", Some("Cmd+Ctrl+S"))?)
        .separator()
        .item(&item("menu_tab_transcript", "Стенограма", Some("CmdOrCtrl+1"))?)
        .item(&item("menu_tab_document", "Документ", Some("CmdOrCtrl+2"))?)
        .separator()
        .item(&item("menu_text_bigger", "Більший текст", Some("CmdOrCtrl+Equal"))?)
        .item(&item("menu_text_smaller", "Менший текст", Some("CmdOrCtrl+Minus"))?)
        .item(&item("menu_text_normal", "Звичайний розмір тексту", Some("CmdOrCtrl+0"))?)
        .separator()
        .item(&PredefinedMenuItem::fullscreen(app, Some("На весь екран"))?)
        .build()?;
    let window = SubmenuBuilder::with_id(app, WINDOW_MENU, "Вікно")
        .item(&PredefinedMenuItem::minimize(app, Some("Згорнути"))?)
        .item(&PredefinedMenuItem::maximize(app, Some("Масштабувати"))?)
        .build()?;
    let help = SubmenuBuilder::new(app, "Довідка")
        .item(&item("menu_whats_new", "Що нового", None)?)
        .item(&item("menu_privacy", "Приватність і дані", None)?)
        .separator()
        .item(&item("menu_mark", "Позначити проблему", Some("CmdOrCtrl+Shift+P"))?)
        // One report form for a problem, an idea or how the app works (0.4.19)
        .item(&item("menu_report", "Надіслати звіт…", None)?)
        .separator()
        .item(&item("menu_github", "Сторінка проєкту на GitHub", None)?)
        .build()?;
    Menu::with_items(app, &[&app_menu, &file, &edit, &recording, &view, &window, &help])
}

const PROJECT: &str = "https://github.com/pulmanovsky/protokol";

/// «Вікно» lists the main window and «Google Meet» while the Meet window is
/// open, to switch between them
pub fn show_meet_window_item<R: Runtime>(app: &AppHandle<R>, open: bool) {
    let Some(menu) = app.menu() else { return };
    let Some(MenuItemKind::Submenu(window)) = menu.get(WINDOW_MENU) else { return };
    let present = window.get(MEET_WINDOW_ITEM);
    if open && present.is_none() {
        if let Ok(sep) = PredefinedMenuItem::separator(app) {
            if window.append(&sep).is_ok() {
                *MEET_SEPARATOR.lock().unwrap() = Some(sep.id().clone());
            }
        }
        for (id, text) in [(MAIN_WINDOW_ITEM, "Протокол"), (MEET_WINDOW_ITEM, "Google Meet")] {
            if let Ok(item) = MenuItemBuilder::with_id(id, text).build(app) {
                let _ = window.append(&item);
            }
        }
    } else if !open {
        for id in [MAIN_WINDOW_ITEM, MEET_WINDOW_ITEM] {
            if let Some(item) = window.get(id) {
                let _ = window.remove(&item);
            }
        }
        if let Some(id) = MEET_SEPARATOR.lock().unwrap().take() {
            if let Some(sep) = window.get(&id) {
                let _ = window.remove(&sep);
            }
        }
    }
}

/// What the menu's own items do (the system's items work by themselves)
pub fn on_event<R: Runtime>(app: &AppHandle<R>, id: &str) {
    // Recording: the same paths as the menu bar icon
    match id {
        "menu_record_new" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if !crate::is_recording().await {
                    crate::tray::handle_menu_event(&app, "toggle_recording");
                } else if let Some(w) = app.get_webview_window("main") {
                    let _ = w.show();
                    let _ = w.set_focus();
                }
            });
            return;
        }
        "menu_record_pause" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if !crate::is_recording().await {
                    return;
                }
                let paused = crate::audio::recording_commands::is_recording_paused().await;
                crate::tray::handle_menu_event(&app, if paused { "resume_recording" } else { "pause_recording" });
            });
            return;
        }
        "menu_record_stop" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if crate::is_recording().await {
                    crate::tray::handle_menu_event(&app, "stop_recording");
                }
            });
            return;
        }
        "menu_mic" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if !crate::is_recording().await {
                    return;
                }
                let muted = crate::audio::recording_commands::get_mic_muted().await;
                let _ = crate::audio::recording_commands::set_mic_muted(app, !muted).await;
            });
            return;
        }
        "menu_meet" | MEET_WINDOW_ITEM => {
            // Builds webviews: not on the main thread, where menu events run
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = crate::meet::open(&app, None, None) {
                    log::warn!("Meet: {e}");
                }
            });
            return;
        }
        "menu_mark" => {
            // A mark in the journal at this moment; the windows show that it was made
            crate::report::mark_now(app, None, "menu");
            return;
        }
        "menu_privacy" | "menu_github" => {
            let url = if id == "menu_github" { PROJECT.to_string() } else { format!("{PROJECT}/blob/main/PRIVACY_POLICY.md") };
            let _ = std::process::Command::new("open").arg(url).spawn();
            return;
        }
        "menu_settings" | "menu_about" | "menu_check_updates" => {
            let query = match id {
                "menu_about" => "section=about",
                "menu_check_updates" => "section=about&check=1",
                _ => "",
            };
            if let Err(e) = crate::settings_window::open(app, query) {
                log::warn!("Settings window: {e}");
            }
            return;
        }
        _ => {}
    }
    let Some(window) = app.get_webview_window("main") else { return };
    let _ = window.show();
    let _ = window.set_focus();
    let js = match id {
        "menu_import" => "window.dispatchEvent(new CustomEvent('protokol:menu-import'))",
        "menu_whats_new" => "window.dispatchEvent(new CustomEvent('protokol:whats-new'))",
        "menu_report" => "window.dispatchEvent(new CustomEvent('protokol:feedback', { detail: 'problem' }))",
        "menu_export" => "window.dispatchEvent(new CustomEvent('protokol:menu', { detail: 'export' }))",
        "menu_find" => "window.dispatchEvent(new CustomEvent('protokol:menu', { detail: 'find' }))",
        "menu_sidebar" => "window.dispatchEvent(new CustomEvent('protokol:menu', { detail: 'sidebar' }))",
        "menu_tab_transcript" => "window.dispatchEvent(new CustomEvent('protokol:menu', { detail: 'tab-transcript' }))",
        "menu_tab_document" => "window.dispatchEvent(new CustomEvent('protokol:menu', { detail: 'tab-document' }))",
        "menu_text_bigger" => "window.dispatchEvent(new CustomEvent('protokol:menu', { detail: 'text-bigger' }))",
        "menu_text_smaller" => "window.dispatchEvent(new CustomEvent('protokol:menu', { detail: 'text-smaller' }))",
        "menu_text_normal" => "window.dispatchEvent(new CustomEvent('protokol:menu', { detail: 'text-normal' }))",
        _ => return,
    };
    let _ = window.eval(js);
}

/// A native «are you sure?» (the web view's own `confirm()` shows nothing and says yes)
#[tauri::command]
pub async fn api_confirm<R: Runtime>(app: AppHandle<R>, window: tauri::WebviewWindow<R>, title: String, message: String, ok: String, cancel: String, destructive: Option<bool>) -> bool {
    // Test runs only: the answer without a system dialog
    #[cfg(feature = "test-hooks")]
    if let Ok(a) = std::env::var("PROTOKOL_TEST_CONFIRM") {
        log::info!("api_confirm «{}»: {} (test answer)", title, a);
        return a == "yes";
    }
    #[cfg(target_os = "macos")]
    if destructive == Some(true) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (parent, heading) = (window.clone(), title.clone());
        let shown = app.run_on_main_thread(move || unsafe { confirm_delete(parent.ns_window().ok(), &heading, &message, &ok, &cancel, tx) });
        let answer = shown.is_ok() && rx.await.unwrap_or(false);
        log::info!("api_confirm «{}»: {}", title, if answer { "yes" } else { "no" });
        return answer;
    }
    let _ = (&window, destructive);
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    let mut builder = app.dialog().message(message).title(title.clone()).kind(MessageDialogKind::Warning).buttons(MessageDialogButtons::OkCancelCustom(ok, cancel));
    if let Some(window) = app.get_webview_window("main") {
        builder = builder.parent(&window);
    }
    let answer = tauri::async_runtime::spawn_blocking(move || builder.blocking_show()).await.unwrap_or(false);
    log::info!("api_confirm «{}»: {}", title, if answer { "yes" } else { "no" });
    answer
}

/// NSAlertFirstButtonReturn (the deleting button) and NSAlertSecondButtonReturn («Скасувати»)
#[cfg(target_os = "macos")]
const ALERT_DELETE: isize = 1000;
#[cfg(target_os = "macos")]
const ALERT_CANCEL: isize = 1001;

/// The system's alert before something is deleted. «Скасувати» is the default
/// button: Enter and Esc cancel, the deleting button is red and takes a click.
#[cfg(target_os = "macos")]
unsafe fn delete_alert(title: &str, message: &str, ok: &str, cancel: &str) -> objc2::rc::Retained<objc2::runtime::AnyObject> {
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    use objc2_foundation::NSString;
    let alert: Retained<AnyObject> = msg_send![class!(NSAlert), new];
    let _: () = msg_send![&*alert, setMessageText: &*NSString::from_str(title)];
    let _: () = msg_send![&*alert, setInformativeText: &*NSString::from_str(message)];
    let delete: Retained<AnyObject> = msg_send![&*alert, addButtonWithTitle: &*NSString::from_str(ok)];
    let keep: Retained<AnyObject> = msg_send![&*alert, addButtonWithTitle: &*NSString::from_str(cancel)];
    let _: () = msg_send![&*delete, setHasDestructiveAction: true];
    default_to_cancel(&delete, &keep);
    alert
}

#[cfg(target_os = "macos")]
unsafe fn default_to_cancel(delete: &objc2::runtime::AnyObject, keep: &objc2::runtime::AnyObject) {
    use objc2::msg_send;
    use objc2_foundation::NSString;
    let _: () = msg_send![delete, setKeyEquivalent: &*NSString::from_str("")];
    let _: () = msg_send![keep, setKeyEquivalent: &*NSString::from_str("\r")];
}

/// Shows it on the window that asked (main thread only) and sends the answer
#[cfg(target_os = "macos")]
unsafe fn confirm_delete(parent: Option<*mut std::ffi::c_void>, title: &str, message: &str, ok: &str, cancel: &str, tx: tokio::sync::oneshot::Sender<bool>) {
    use block2::RcBlock;
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    use std::{cell::{Cell, RefCell}, rc::Rc};
    const KEY_DOWN: u64 = 1 << 10;
    const ENTER_ESC: [u16; 3] = [36, 76, 53]; // Return, Enter of the number pad, Esc

    let alert = delete_alert(title, message, ok, cancel);
    let sheet: Retained<AnyObject> = msg_send![&*alert, window];
    let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
    let parent = parent.and_then(|p| Retained::retain(p as *mut AnyObject)).filter(|p| {
        let visible: bool = msg_send![&**p, isVisible];
        visible
    });

    // An alert takes Esc only for a button named «Cancel» in English. Enter too is
    // answered here, so that it can never delete, whatever the system makes the default.
    let on_key = {
        let (sheet, app, parent) = (sheet.clone(), app.clone(), parent.clone());
        RcBlock::new(move |event: *mut AnyObject| -> *mut AnyObject {
            let code: u16 = msg_send![event, keyCode];
            let window: *mut AnyObject = msg_send![event, window];
            if !ENTER_ESC.contains(&code) || !std::ptr::eq(window, &*sheet) {
                return event;
            }
            match &parent {
                Some(p) => { let _: () = msg_send![&**p, endSheet: &*sheet, returnCode: ALERT_CANCEL]; }
                None => { let _: () = msg_send![&*app, stopModalWithCode: ALERT_CANCEL]; }
            }
            std::ptr::null_mut()
        })
    };
    let monitor: Option<Retained<AnyObject>> = msg_send![class!(NSEvent), addLocalMonitorForEventsMatchingMask: KEY_DOWN, handler: &*on_key];
    let monitor = Rc::new(RefCell::new(monitor));
    let tx = Cell::new(Some(tx));
    let finish = move |code: isize| {
        if let Some(m) = monitor.borrow_mut().take() {
            let _: () = msg_send![class!(NSEvent), removeMonitor: &*m];
        }
        if let Some(tx) = tx.take() {
            let _ = tx.send(code == ALERT_DELETE);
        }
    };
    match parent {
        Some(p) => {
            let held = alert.clone(); // kept until the answer
            let done = RcBlock::new(move |code: isize| {
                let _ = &held;
                finish(code)
            });
            let _: () = msg_send![&*alert, beginSheetModalForWindow: &*p, completionHandler: &*done];
            // The system takes the key off the second button as the sheet opens
            let buttons: Retained<AnyObject> = msg_send![&*alert, buttons];
            let delete: Retained<AnyObject> = msg_send![&*buttons, objectAtIndex: 0usize];
            let keep: Retained<AnyObject> = msg_send![&*buttons, objectAtIndex: 1usize];
            default_to_cancel(&delete, &keep);
        }
        None => {
            let code: isize = msg_send![&*alert, runModal];
            finish(code)
        }
    }
}

/// A folder chosen in the system's panel (None: cancelled)
#[tauri::command]
pub async fn api_pick_folder<R: Runtime>(app: AppHandle<R>, title: String) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    let builder = app.dialog().file().set_title(title);
    tauri::async_runtime::spawn_blocking(move || builder.blocking_pick_folder()).await.ok().flatten().and_then(|p| p.into_path().ok()).map(|p| p.to_string_lossy().to_string())
}

/// What an offline models folder may hold, and where each goes in the app's data
fn model_target(name: &str) -> Option<&'static str> {
    match name {
        n if n.starts_with("ggml-") && n.ends_with(".bin") => Some(""),
        "segmentation-3.0.onnx" | "voice-embedding.onnx" => Some("speakers"),
        n if n.ends_with(".gguf") => Some("summary"),
        "w2v-uk-int8.onnx" | "vocab.json" => Some("aligner"),
        _ => None,
    }
}

#[derive(Clone, serde::Serialize)]
pub struct ImportedModels {
    pub copied: Vec<String>,
    pub skipped: Vec<String>,
}

/// Models from a folder (a USB stick, a shared drive): for Macs without the
/// internet. Known files are copied into the app's models folder (on the same
/// disk, copied without taking room twice); files already there are skipped.
#[tauri::command]
pub async fn api_import_models<R: Runtime>(app: AppHandle<R>, folder: String) -> Result<ImportedModels, String> {
    let models = app.path().app_data_dir().map_err(|e| e.to_string())?.join("models");
    tauri::async_runtime::spawn_blocking(move || import_models(std::path::Path::new(&folder), &models)).await.map_err(|e| e.to_string())?
}

pub(crate) fn import_models(from: &std::path::Path, models: &std::path::Path) -> Result<ImportedModels, String> {
    let mut found: Vec<std::path::PathBuf> = Vec::new();
    let mut walk = vec![(from.to_path_buf(), 0)];
    while let Some((dir, depth)) = walk.pop() {
        for entry in std::fs::read_dir(&dir).map_err(|e| format!("Не вдалося відкрити папку: {e}"))?.flatten() {
            let p = entry.path();
            if p.is_dir() && depth < 2 {
                walk.push((p, depth + 1));
            } else if p.is_file() && p.file_name().and_then(|n| n.to_str()).and_then(model_target).is_some() {
                found.push(p);
            }
        }
    }
    if found.is_empty() {
        return Err("У папці немає моделей «Протоколу»".into());
    }
    let (mut copied, mut skipped) = (Vec::new(), Vec::new());
    for p in found {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
        let dest_dir = models.join(model_target(&name).unwrap_or_default());
        std::fs::create_dir_all(&dest_dir).map_err(|e| e.to_string())?;
        let dest = dest_dir.join(&name);
        let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        if std::fs::metadata(&dest).map(|m| m.len() == size).unwrap_or(false) {
            skipped.push(name);
            continue;
        }
        // Copied beside, then put in place: a half-copied model is never used
        let part = dest_dir.join(format!(".{name}.part"));
        std::fs::copy(&p, &part).map_err(|e| format!("Не вдалося скопіювати {name}: {e}"))?;
        std::fs::rename(&part, &dest).map_err(|e| e.to_string())?;
        copied.push(name);
    }
    log::info!("Models from a folder: {} copied, {} already there", copied.len(), skipped.len());
    Ok(ImportedModels { copied, skipped })
}

#[cfg(test)]
mod model_import_tests {
    #[test]
    fn known_models_go_to_their_places_and_others_are_left() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(from.path().join("pack/speakers")).unwrap();
        std::fs::write(from.path().join("pack/ggml-large-v3.bin"), b"w").unwrap();
        std::fs::write(from.path().join("pack/speakers/voice-embedding.onnx"), b"v").unwrap();
        std::fs::write(from.path().join("pack/Model.Q4_K_M.gguf"), b"g").unwrap();
        std::fs::write(from.path().join("pack/notes.txt"), b"n").unwrap();
        let r = super::import_models(from.path(), to.path()).unwrap();
        assert_eq!(r.copied.len(), 3);
        assert!(to.path().join("ggml-large-v3.bin").is_file());
        assert!(to.path().join("speakers/voice-embedding.onnx").is_file());
        assert!(to.path().join("summary/Model.Q4_K_M.gguf").is_file());
        assert!(!to.path().join("notes.txt").exists());
        // Again: nothing to copy
        let again = super::import_models(from.path(), to.path()).unwrap();
        assert_eq!((again.copied.len(), again.skipped.len()), (0, 3));
        assert!(super::import_models(to.path().join("speakers").as_path(), tempfile::tempdir().unwrap().path()).is_ok());
    }
}

#[cfg(test)]
mod whats_new_tests {
    /// Every release tells what it brought: the window «Що нового» has an
    /// entry for this version, at the top of the list (frontend/src/lib/whatsNew.ts)
    #[test]
    fn this_version_has_its_whats_new_entry_first() {
        let text = include_str!("../../src/lib/whatsNew.ts");
        let first = text.find("version: '").map(|i| &text[i + "version: '".len()..]).and_then(|t| t.split('\'').next()).unwrap_or("");
        assert_eq!(first, env!("CARGO_PKG_VERSION"), "add this version's entry at the top of RELEASES in src/lib/whatsNew.ts");
    }
}
