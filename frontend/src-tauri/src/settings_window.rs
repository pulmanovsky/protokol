//! «Налаштування» in a window of their own, as in Mail and Safari: ⌘, (or the
//! button in the main window) opens it, or brings it to the front on the pane
//! asked for. The page is `app/settings` with the 7 panes as tabs on top.

use tauri::{AppHandle, Manager, Runtime, WebviewUrl, WebviewWindowBuilder};

pub const SETTINGS_LABEL: &str = "settings";

const WIDTH: f64 = 780.0;
const HEIGHT: f64 = 680.0;

/// Only what our own links put there (`section=meet&view=history`): nothing
/// that could end a string in the script below or point somewhere else
fn clean(query: &str) -> String {
    query
        .trim_start_matches('/')
        .trim_start_matches("settings")
        .trim_start_matches('?')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '=' | '&' | '_' | '-'))
        .take(120)
        .collect()
}

pub fn open<R: Runtime>(app: &AppHandle<R>, query: &str) -> tauri::Result<()> {
    let query = clean(query);
    if let Some(window) = app.get_webview_window(SETTINGS_LABEL) {
        if !query.is_empty() {
            let js = format!("window.dispatchEvent(new CustomEvent('protokol:settings-open', {{ detail: '{query}' }}))");
            let _ = window.eval(&js);
        }
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return Ok(());
    }
    let url = if query.is_empty() { "settings".to_string() } else { format!("settings?{query}") };
    let builder = WebviewWindowBuilder::new(app, SETTINGS_LABEL, WebviewUrl::App(url.into()))
        .title("Налаштування")
        .inner_size(WIDTH, HEIGHT)
        .min_inner_size(640.0, 460.0)
        .resizable(true)
        .maximizable(false)
        .center()
        // The app's theme from the first frame (macOS's could be the other one)
        .theme(crate::window_theme::saved(app))
        // Shown during screen sharing only if the main window is
        .content_protected(crate::island::main_protected());
    #[cfg(target_os = "macos")]
    let builder = builder
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true);
    // No toolbar here: Apple's own settings windows (Mail) keep the small
    // corner, and a preference-style toolbar would put the window buttons in
    // the tab row (window_shape.rs is for the main window only)
    let window = builder.build()?;
    let _ = window.set_focus();
    Ok(())
}

#[tauri::command]
pub fn open_settings_window<R: Runtime>(app: AppHandle<R>, query: Option<String>) -> Result<(), String> {
    open(&app, query.as_deref().unwrap_or("")).map_err(|e| e.to_string())
}

/// Brings the main window forward (a link in Settings opened a page there)
#[tauri::command]
pub fn show_main_window<R: Runtime>(app: AppHandle<R>) {
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.unminimize();
        let _ = main.show();
        let _ = main.set_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::clean;

    #[test]
    fn only_plain_section_words_reach_the_page() {
        assert_eq!(clean("section=about&check=1"), "section=about&check=1");
        assert_eq!(clean("/settings?section=memory&view=history"), "section=memory&view=history");
        assert_eq!(clean("section=x'));alert(1);//"), "section=xalert1");
        assert_eq!(clean(""), "");
    }
}
