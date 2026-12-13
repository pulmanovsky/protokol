'use client';

import React, { createContext, useCallback, useContext, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { emit, listen } from '@tauri-apps/api/event';

/** A theme chosen in one window (Settings) applies in every window */
const THEME_EVENT = 'theme-mode-changed';

export type ThemeMode = 'system' | 'light' | 'dark';
export type ResolvedTheme = 'light' | 'dark';

export const THEME_STORAGE_KEY = 'protokol-theme';

/**
 * Inline script for <head>: applies the saved theme before first paint so the
 * window never flashes light when the user picked dark.
 */
export const themeBootScript = `(function(){try{var m=localStorage.getItem('${THEME_STORAGE_KEY}')||'system';var d=m==='dark'||(m==='system'&&window.matchMedia('(prefers-color-scheme: dark)').matches);document.documentElement.classList.toggle('dark',d);document.documentElement.style.colorScheme=d?'dark':'light';}catch(e){}})();`;

interface ThemeContextValue {
  mode: ThemeMode;
  resolved: ResolvedTheme;
  setMode: (mode: ThemeMode) => void;
}

const ThemeContext = createContext<ThemeContextValue | null>(null);

function readStoredMode(): ThemeMode {
  try {
    const value = localStorage.getItem(THEME_STORAGE_KEY);
    if (value === 'light' || value === 'dark' || value === 'system') return value;
  } catch {
    // Storage unavailable — fall back to following the system
  }
  return 'system';
}

function systemPrefersDark(): boolean {
  return typeof window !== 'undefined' && window.matchMedia('(prefers-color-scheme: dark)').matches;
}

export function ThemeProvider({ children }: { children: React.ReactNode }) {
  const [mode, setModeState] = useState<ThemeMode>('system');
  const [systemDark, setSystemDark] = useState(false);
  // The saved choice is read: before that, 'system' is only a placeholder
  const [loaded, setLoaded] = useState(false);

  useEffect(() => {
    setModeState(readStoredMode());
    setLoaded(true);
    setSystemDark(systemPrefersDark());

    const media = window.matchMedia('(prefers-color-scheme: dark)');
    const onChange = (e: MediaQueryListEvent) => setSystemDark(e.matches);
    media.addEventListener('change', onChange);
    let un: (() => void) | undefined;
    let alive = true;
    listen<ThemeMode>(THEME_EVENT, (e) => {
      if (e.payload === 'light' || e.payload === 'dark' || e.payload === 'system') setModeState(e.payload);
    })
      .then((f) => {
        if (alive) un = f;
        else f();
      })
      .catch(() => {});
    return () => {
      alive = false;
      un?.();
      media.removeEventListener('change', onChange);
    };
  }, []);

  const resolved: ResolvedTheme = mode === 'dark' || (mode === 'system' && systemDark) ? 'dark' : 'light';

  useEffect(() => {
    const root = document.documentElement;
    root.classList.toggle('dark', resolved === 'dark');
    root.style.colorScheme = resolved;
  }, [resolved]);

  // Keep the native macOS vibrancy behind the webview in step with the chosen theme.
  // Not with the placeholder: the window took the saved theme at start (window_theme.rs),
  // and «system» for a moment would turn a light window dark on a dark Mac
  useEffect(() => {
    if (!loaded) return;
    getCurrentWindow()
      .setTheme(mode === 'system' ? null : mode)
      .catch((error) => console.warn('[Theme] Failed to set native window theme:', error));
    // The Google Meet window's frame follows the app too
    invoke('meet_set_theme', { theme: mode === 'system' ? null : mode }).catch(() => {});
    // Kept for the next start, before any page runs
    invoke('api_remember_theme', { mode }).catch(() => {});
  }, [mode, loaded]);

  const setMode = useCallback((next: ThemeMode) => {
    setModeState(next);
    try {
      localStorage.setItem(THEME_STORAGE_KEY, next);
    } catch {
      // Not persisted; the choice still applies for this session
    }
    void emit(THEME_EVENT, next).catch(() => {});
  }, []);

  return <ThemeContext.Provider value={{ mode, resolved, setMode }}>{children}</ThemeContext.Provider>;
}

export function useTheme(): ThemeContextValue {
  const context = useContext(ThemeContext);
  if (!context) throw new Error('useTheme must be used within a ThemeProvider');
  return context;
}
