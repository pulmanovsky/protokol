'use client';

import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';

/** The microphone of the running recording (audio/microphone_keeper.rs) */
export interface RecordingMic {
  /** off: not among the chosen sources; other: the wanted one does not answer
      and another one is recorded; missing: none answers */
  state: 'off' | 'no_access' | 'opening' | 'wanted' | 'other' | 'missing';
  /** The one that is recorded */
  name: string | null;
  /** The one chosen in the app, or the one macOS uses now */
  wanted: string | null;
  /** The Mac's sound is recorded */
  system_sound: boolean;
}

/** Each change of the recording's microphone; null when nothing is recorded */
export function onRecordingMic(changed: (mic: RecordingMic | null) => void): Promise<UnlistenFn> {
  return listen<RecordingMic | null>('recording-microphone', (e) => changed(e.payload));
}

export function useRecordingMic(): RecordingMic | null {
  const [mic, setMic] = useState<RecordingMic | null>(null);
  useEffect(() => {
    let gone = false;
    invoke<RecordingMic | null>('recording_microphone')
      .then((now) => {
        if (!gone) setMic(now);
      })
      .catch(() => {});
    const un = onRecordingMic((now) => {
      if (!gone) setMic(now);
    });
    return () => {
      gone = true;
      un.then((f) => f());
    };
  }, []);
  return mic;
}

/** No microphone is recorded although one is wanted */
export const withoutMic = (mic: RecordingMic | null): boolean => mic?.state === 'missing' || mic?.state === 'no_access';

/** What stays on the recording screen under the microphone while something is not as wanted */
export function micHint(mic: RecordingMic | null): string | null {
  switch (mic?.state) {
    case 'other':
      return `Мікрофон «${mic.wanted}» не відповідає. Записується «${mic.name}». Щойно «${mic.wanted}» запрацює, запис повернеться до нього сам.`;
    case 'missing':
      return `Жоден мікрофон не відповідає. ${rest(mic)} Щойно мікрофон запрацює, він підключиться сам.`;
    case 'no_access':
      return `Протокол не має доступу до мікрофона. ${rest(mic)}`;
    case 'opening':
      return 'Мікрофон підключається';
    default:
      return null;
  }
}

const rest = (mic: RecordingMic) => (mic.system_sound ? 'Записується лише звук Mac.' : 'Звук Mac теж не записується.');

export interface MicNews {
  kind: 'info' | 'success' | 'error';
  title: string;
  text?: string;
}

/** What a change is worth telling at once. Nothing when all is as wanted from the start. */
export function micNews(before: RecordingMic | null, now: RecordingMic | null): MicNews | null {
  switch (now?.state) {
    case 'wanted':
      if (!before) return null;
      if (before.state === 'other' || withoutMic(before)) return { kind: 'success', title: `Мікрофон «${now.name}» записується` };
      // macOS went over to another microphone, and the recording with it
      return before.state === 'wanted' && before.name !== now.name
        ? { kind: 'info', title: `Записується мікрофон «${now.name}»` }
        : null;
    case 'other':
      return {
        kind: 'info',
        title: `Записується мікрофон «${now.name}»`,
        text: `Мікрофон «${now.wanted}» не відповідає. Щойно він запрацює, запис повернеться до нього сам.`,
      };
    case 'missing':
      return { kind: 'error', title: 'Запис іде без мікрофона', text: micHint(now) ?? undefined };
    case 'no_access':
      return { kind: 'error', title: 'Запис іде без мікрофона', text: micHint(now) ?? undefined };
    default:
      return null;
  }
}
