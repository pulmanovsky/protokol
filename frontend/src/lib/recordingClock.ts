import { useEffect, useRef, useState } from 'react';

/**
 * The recording time on screen. The core's own count (time since the start,
 * pauses taken off) is read now and then; in between the time runs on from
 * the last reading by the real clock. It used to add one second per timer
 * tick and be set back at every reading: a webview whose timers ran late or
 * in a burst showed 1:07 and then went back to 1:05.
 */
export function useRecordingClock(running: boolean): [number, (seconds: number) => void] {
  const base = useRef({ seconds: 0, at: 0 });
  const [shown, setShown] = useState(0);

  const now = () => (typeof performance !== 'undefined' ? performance.now() : Date.now());
  const current = (live: boolean) => base.current.seconds + (live ? (now() - base.current.at) / 1000 : 0);

  // A pause or a resume starts the count from where it is
  const wasRunning = useRef(running);
  if (wasRunning.current !== running) {
    base.current = { seconds: current(wasRunning.current), at: now() };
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
