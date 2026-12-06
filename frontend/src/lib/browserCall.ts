import { invoke } from '@tauri-apps/api/core';

/**
 * A web browser using the microphone, most likely for a Google Meet call open
 * there instead of Protokol's Meet window (browser_call.rs). There the
 * recording has no participants' names and no voice of each one apart, so
 * «Почати запис» asks first, and the call can be opened in Protokol's window.
 */
export interface BrowserCall {
  /** «Chrome», «Safari» … */
  browser: string;
  /** https://meet.google.com/<code> when a window title shows it (then it is
   * Google Meet for sure); usually unknown until «Відкрити в Протоколі» */
  link: string | null;
}

/** The question before a recording (BrowserCallSheets) */
export const ASK_EVENT = 'protokol:browser-call-ask';
/** «Вставте посилання на нараду» (BrowserCallSheets) */
export const PASTE_EVENT = 'protokol:meet-link-paste';

export interface AskDetail {
  call: BrowserCall;
  resolve: (record: boolean) => void;
}

// Without the sheets on screen (first launch) nothing is asked
let sheetsMounted = false;
export function setSheetsMounted(mounted: boolean) {
  sheetsMounted = mounted;
}

export async function currentBrowserCall(): Promise<BrowserCall | null> {
  try {
    return (await invoke<BrowserCall | null>('browser_call_state')) ?? null;
  } catch {
    return null;
  }
}

/** Before a recording starts: true to record now. With a Google Meet call open
 * in a browser it asks whether to open it in Protokol instead. */
export async function okToRecord(): Promise<boolean> {
  if (!sheetsMounted) return true;
  const call = await currentBrowserCall();
  if (!call) return true;
  return new Promise<boolean>((resolve) => {
    window.dispatchEvent(new CustomEvent<AskDetail>(ASK_EVENT, { detail: { call, resolve } }));
  });
}

/** The call in Protokol's Meet window, with a reminder to close it in the
 * browser. Without its link it is read from the browser's tabs (macOS asks
 * once whether Protokol may control the browser), else Protokol asks for it.
 * A `link` given (pasted) that is not a Google Meet link or code is refused
 * with a message. */
export async function openInProtokol(browser: string | null, link: string | null): Promise<void> {
  await invoke('meet_open_from_browser', { browser, link });
}
