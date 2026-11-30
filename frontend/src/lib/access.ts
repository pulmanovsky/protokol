import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';

/** macOS's answer for one kind of access */
export type Access = 'granted' | 'denied' | 'not_asked' | 'unknown';

export interface AccessState {
  microphone: Access;
  /** The computer's sound: without it a call's voices come into the recording as silence */
  system_sound: Access;
}

/** Not allowed for certain. An access macOS says nothing about is not called missing. */
export const lacks = (access: Access | undefined): boolean => access === 'denied' || access === 'not_asked';

/** The names of the places in System Settings, as macOS shows them in Ukrainian and in English */
export const SETTINGS_NAMES = {
  settings: 'Системні параметри (System Settings)',
  privacy: 'Приватність і безпека (Privacy & Security)',
  screenAndSound: 'Записування системного звуку й екрана (Screen & System Audio Recording)',
  soundOnly: 'Тільки записування системного звуку (System Audio Recording Only)',
  microphone: 'Мікрофон (Microphone)',
} as const;

const OPEN_EVENT = 'protokol:access-guide';

/** Shows the window that says which access is missing and how to give it */
export function openAccessGuide(): void {
  window.dispatchEvent(new Event(OPEN_EVENT));
}

export function onOpenAccessGuide(open: () => void): () => void {
  window.addEventListener(OPEN_EVENT, open);
  return () => window.removeEventListener(OPEN_EVENT, open);
}

/**
 * What macOS allows now. Looked at again when the window comes forward and,
 * while something is missing, every two seconds: the mark changes by itself
 * once the access is given. `fresh` asks macOS again about what was denied
 * (the core remembers the first answer of a run): it is used when the window
 * comes forward, which is when the user returns from System Settings.
 */
export function useAccess(): [AccessState | null, (fresh?: boolean) => Promise<AccessState | null>] {
  const [state, setState] = useState<AccessState | null>(null);

  const look = useCallback(async (fresh?: boolean) => {
    try {
      const now = await invoke<AccessState>('access_state', { fresh: fresh === true });
      setState((was) => (was && was.microphone === now.microphone && was.system_sound === now.system_sound ? was : now));
      return now;
    } catch {
      return null;
    }
  }, []);

  useEffect(() => {
    void look();
    const onFocus = () => void look(true);
    window.addEventListener('focus', onFocus);
    return () => window.removeEventListener('focus', onFocus);
  }, [look]);

  const missing = lacks(state?.microphone) || lacks(state?.system_sound);
  useEffect(() => {
    if (!missing) return;
    const every = setInterval(() => void look(), 2000);
    return () => clearInterval(every);
  }, [missing, look]);

  return [state, look];
}
