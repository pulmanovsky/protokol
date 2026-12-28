/**
 * The seconds in which a stopped recording is being saved by the window.
 *
 * The core is ready for the next recording as soon as the last one is closed,
 * but the window still holds that one's text and moves to its page after the
 * save. A recording started meanwhile had its status put back to «nothing is
 * recorded» (no «Завершити запис» button), and could clear the text away
 * before it was saved. So a start waits for the save, and the save then
 * leaves the window to the recording that waits. The save ends only when the
 * saved recording's page is open: a start pressed while the window was on its
 * way there stayed on that page, without its own controls.
 */

/** A save that hangs must not keep the next recording from starting */
const LONGEST_WAIT_MS = 30_000;
/** A page opens in well under a second; one that does not open holds nothing up */
const LONGEST_OPENING_MS = 3_000;
const LOOK_EVERY_MS = 50;

let saving = false;
let starting = 0;
let ended: (() => void)[] = [];

export function savingInProgress(): boolean {
  return saving;
}

export function savingBegins(): void {
  saving = true;
}

export function savingEnds(): void {
  saving = false;
  const waiting = ended;
  ended = [];
  waiting.forEach((go) => go());
}

/** A start was pressed while the last recording is being saved */
export function startWaits(): boolean {
  return starting > 0;
}

/** Before a start: resolves at once, or when the last recording is saved */
export async function lastRecordingSaved(longestMs: number = LONGEST_WAIT_MS): Promise<void> {
  if (!saving) return;
  starting += 1;
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    await Promise.race([
      new Promise<void>((go) => ended.push(go)),
      new Promise<void>((go) => {
        timer = setTimeout(go, longestMs);
      }),
    ]);
  } finally {
    clearTimeout(timer);
    starting -= 1;
  }
}

/** After `router.push`: resolves when the page is open. False: it did not open in time */
export async function pageOpened(isOpen: () => boolean, longestMs: number = LONGEST_OPENING_MS): Promise<boolean> {
  const until = Date.now() + longestMs;
  while (!isOpen()) {
    if (Date.now() >= until) return false;
    await new Promise((go) => setTimeout(go, LOOK_EVERY_MS));
  }
  return true;
}
