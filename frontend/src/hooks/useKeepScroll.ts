import { useEffect, useLayoutEffect, useRef, type RefObject } from 'react';

/** Frames in a row a place is put back for (the content settles) */
const FRAMES = 4;
/** …and no longer than this after the pane is shown, however slow the frames are */
const NO_LONGER_MS = 400;
/** The reader's own moves inside the pane: the place is theirs from then on */
const OWN_MOVES = ['wheel', 'touchmove', 'pointerdown', 'keydown'] as const;

/**
 * The scrolled places inside a pane are kept while the pane is hidden
 * (another tab is shown): a hidden box loses its scroll, so each place is
 * remembered while the pane is seen and put back when it is seen again.
 *
 * Putting back stops at once when the reader moves the page, and on any of
 * the window events named in `stopOn` (a jump to a line that follows the
 * switch of tabs): the place asked for then wins over the remembered one.
 */
export function useKeepScroll(paneRef: RefObject<HTMLElement | null>, shown: boolean, stopOn: readonly string[] = []) {
  const places = useRef(new Map<HTMLElement, number>());
  const watching = useRef(shown);
  // Before the pane is hidden on the page, so that the scroll it loses is not taken for a new place
  if (!shown) watching.current = false;
  const stopOnRef = useRef(stopOn);
  stopOnRef.current = stopOn;

  useEffect(() => {
    const pane = paneRef.current;
    if (!pane) return;
    const remember = (e: Event) => {
      const el = e.target;
      if (!watching.current || !(el instanceof HTMLElement) || el.clientHeight === 0) return;
      places.current.set(el, el.scrollTop);
    };
    pane.addEventListener('scroll', remember, { capture: true, passive: true });
    return () => pane.removeEventListener('scroll', remember, { capture: true });
  }, [paneRef]);

  useLayoutEffect(() => {
    if (!shown) return;
    const pane = paneRef.current;
    const began = performance.now();
    let frame = 0;
    let frames = 0;
    let done = false;
    const names = stopOnRef.current;
    const end = () => {
      done = true;
      window.cancelAnimationFrame(frame);
      OWN_MOVES.forEach((name) => pane?.removeEventListener(name, stop, { capture: true }));
      names.forEach((name) => window.removeEventListener(name, stop));
    };
    // From here on the places are the reader's again
    const stop = () => {
      if (done) return;
      end();
      watching.current = true;
    };
    const put = () => {
      if (done) return;
      for (const [el, top] of places.current) {
        if (!el.isConnected) places.current.delete(el);
        else if (Math.abs(el.scrollTop - top) > 1) el.scrollTop = top;
      }
      if (++frames < FRAMES && performance.now() - began < NO_LONGER_MS) frame = window.requestAnimationFrame(put);
      else stop();
    };
    OWN_MOVES.forEach((name) => pane?.addEventListener(name, stop, { capture: true, passive: true }));
    names.forEach((name) => window.addEventListener(name, stop));
    put();
    // Hidden again (or gone) before the end: nothing is watched
    return end;
  }, [shown, paneRef]);
}
