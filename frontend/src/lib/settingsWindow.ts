import { invoke } from '@tauri-apps/api/core';
import { emit } from '@tauri-apps/api/event';

/**
 * «Налаштування» live in a window of their own (src-tauri/src/settings_window.rs).
 * `openSettings('section=meet')` opens it on that pane, or brings it to the
 * front; inside it the pane just changes.
 */
export const SETTINGS_OPEN_EVENT = 'protokol:settings-open';

export function inSettingsWindow(): boolean {
  if (typeof window === 'undefined') return false;
  const label = (window as unknown as { __TAURI_INTERNALS__?: { metadata?: { currentWindow?: { label?: string } } } }).__TAURI_INTERNALS__?.metadata?.currentWindow?.label;
  return label === 'settings';
}

export function openSettings(query = ''): void {
  const q = query.replace(/^\/?settings\??/, '').replace(/^\?/, '');
  if (inSettingsWindow()) {
    window.dispatchEvent(new CustomEvent(SETTINGS_OPEN_EVENT, { detail: q }));
    return;
  }
  void invoke('open_settings_window', { query: q || null }).catch((e) => console.warn('[settings] window not opened', e));
}

/** A page of the main window (Словник, a meeting) opened from Settings */
export const OPEN_IN_MAIN_EVENT = 'open-in-main';

export function openInMain(path: string): void {
  void emit(OPEN_IN_MAIN_EVENT, path).catch(() => {});
  void invoke('show_main_window').catch(() => {});
}
