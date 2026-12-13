//! The app's own theme (Settings → Вигляд) for the native windows before
//! their pages have drawn.
//!
//! The page keeps the theme in its own storage and tells macOS only once it
//! runs, so a window in light theme on a Mac in dark theme showed the dark
//! window material for a moment at start. The choice is kept in a small file
//! too and given to the windows as they are made.

use std::path::PathBuf;
use tauri::{AppHandle, Manager, Runtime, Theme};

const FILE: &str = "window-theme.txt";

fn path<R: Runtime>(app: &AppHandle<R>) -> Option<PathBuf> {
    app.path().app_data_dir().ok().map(|d| d.join(FILE))
}

/// The theme a word stands for: none («як у macOS») for anything but light or dark
fn theme_of(word: &str) -> Option<Theme> {
    match word.trim() {
        "light" => Some(Theme::Light),
        "dark" => Some(Theme::Dark),
        _ => None,
    }
}

/// The saved theme; none follows macOS (also when nothing was saved yet)
pub fn saved<R: Runtime>(app: &AppHandle<R>) -> Option<Theme> {
    path(app).and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| theme_of(&s))
}

/// The main window takes the saved theme at once, before its page runs
pub fn apply_at_start<R: Runtime>(app: &AppHandle<R>) {
    if let (Some(theme), Some(main)) = (saved(app), app.get_webview_window("main")) {
        let _ = main.set_theme(Some(theme));
    }
}

/// Kept when the page applies a theme: «light», «dark» or «system»
#[tauri::command]
pub fn api_remember_theme<R: Runtime>(app: AppHandle<R>, mode: String) -> Result<(), String> {
    let word = match mode.as_str() {
        "light" | "dark" | "system" => mode,
        _ => return Err("unknown theme".into()),
    };
    let Some(path) = path(&app) else { return Ok(()) };
    if std::fs::read_to_string(&path).is_ok_and(|s| s.trim() == word) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(&path, word).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_light_and_dark_are_kept_as_themes() {
        assert_eq!(theme_of("light"), Some(Theme::Light));
        assert_eq!(theme_of("dark\n"), Some(Theme::Dark));
        assert_eq!(theme_of("system"), None);
        assert_eq!(theme_of(""), None);
    }
}
