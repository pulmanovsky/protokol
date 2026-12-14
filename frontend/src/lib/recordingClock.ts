import { useEffect, useRef, useState } from 'react';

/**
 * The recording time on screen. The core's own count (time since the start,
 * pauses taken off) is read now and then; in between the time runs on from
 * the last reading by the real clock. It used to add one second per timer
 * tick and be set back at every reading: a webview whose timers ran late or
 * in a burst showed 1:07 and then went back to 1:05.
 *
 * `initial` is the core's count known when the clock appears (the page
 * changed during a recording). Without a reading the time does not run on:
 * it used to run from 0 at the moment the page was loaded, so a page opened
 * during a recording showed the time since the app's start and, as the time
 * never goes back, kept it until the real time caught up.
 */
export function useRecordingClock(running: boolean, initial?: number | null): [number, (seconds: number) => void] {
  const now = () => (typeof performance !== 'undefined' ? performance.now() : Date.now());
  /** The last reading and when it came; `at` is null until the first one */
  const base = useRef<{ seconds: number; at: number | null }>(
    initial != null ? { seconds: initial, at: now() } : { seconds: 0, at: null },
  );
  const [shown, setShown] = useState(() => (initial != null ? Math.floor(Math.max(0, initial)) : 0));

  const current = (live: boolean) => {
    const { seconds, at } = base.current;
    return seconds + (live && at != null ? (now() - at) / 1000 : 0);
  };

  // A pause or a resume starts the count from where it is
  const wasRunning = useRef(running);
  if (wasRunning.current !== running) {
    base.current = { seconds: current(wasRunning.current), at: base.current.at == null ? null : now() };
    wasRunning.current = running;
  }

  useEffect(() => {
    if (!running) return;
    const update = () => {
      const seconds = Math.floor(current(true));
      // While it runs the time never goes back
      setShown((last) => Math.max(last, seconds));
    };
    update();
    const timer = setInterval(update, 250);
    return () => clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [running]);

  /** The core's count; 0 starts a new recording */
  const set = (seconds: number) => {
    base.current = { seconds, at: now() };
    const whole = Math.floor(seconds);
    setShown((last) => (whole === 0 || !running ? whole : Math.max(last, whole)));
  };
  return [shown, set];
}

/** 12:41 under an hour, 1:02:41 after */
export function clockText(total: number): string {
  const s = Math.max(0, Math.floor(total));
  const h = Math.floor(s / 3600);
  const mm = String(Math.floor((s % 3600) / 60)).padStart(h > 0 ? 2 : 1, '0');
  const ss = String(s % 60).padStart(2, '0');
  return h > 0 ? `${h}:${mm}:${ss}` : `${mm}:${ss}`;
}
