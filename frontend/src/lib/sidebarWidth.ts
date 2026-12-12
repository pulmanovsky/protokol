// The open sidebar's width, as in Finder, Mail and Notes: the user drags its
// edge between 180 and 320 pt; a double click brings back the standard 212.
// The width is a CSS variable on <html> (--sidebar-saved-w), so dragging does
// not re-render the app. globals.css turns it into --sidebar-open-w, which
// also leaves the content column at least as wide as in a 760 pt window with
// the standard sidebar. The width is kept, and the next start draws it before
// React runs (boot script in layout.tsx).
const KEY = 'protokol.sidebarWidth';

export const SIDEBAR_MIN = 180;
export const SIDEBAR_MAX = 320;
export const SIDEBAR_DEFAULT = 212;
/** The content column never gets narrower than this (760 pt window, 212 pt sidebar, 8 pt insets) */
const CONTENT_MIN = 532;

export const validSidebarWidth = (w: unknown): w is number =>
  typeof w === 'number' && Number.isFinite(w) && w >= SIDEBAR_MIN && w <= SIDEBAR_MAX;

/** The widest the sidebar may be in the window as it is now */
export function sidebarMaxNow(): number {
  const inset = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--sidebar-inset')) || 0;
  return Math.max(SIDEBAR_MIN, Math.min(SIDEBAR_MAX, window.innerWidth - CONTENT_MIN - 2 * inset));
}

/** Shows this width at once (null = the standard one) */
export function showSidebarWidth(w: number | null): void {
  const root = document.documentElement;
  if (w === null || w === SIDEBAR_DEFAULT) root.style.removeProperty('--sidebar-saved-w');
  else root.style.setProperty('--sidebar-saved-w', `${w}px`);
}

/** Keeps the width for the next start (null = the standard one) */
export function saveSidebarWidth(w: number | null): void {
  try {
    if (w === null || w === SIDEBAR_DEFAULT) localStorage.removeItem(KEY);
    else localStorage.setItem(KEY, String(w));
  } catch {
    // Storage refused: the width lasts until the app closes
  }
}

export const sidebarWidthBootScript = `(function(){try{var w=Number(localStorage.getItem('${KEY}'));if(w>=${SIDEBAR_MIN}&&w<=${SIDEBAR_MAX})document.documentElement.style.setProperty('--sidebar-saved-w',w+'px');}catch(e){}})();`;
