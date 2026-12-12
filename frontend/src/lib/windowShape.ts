import { invoke } from '@tauri-apps/api/core';

// The main window follows the macOS it runs on (window_shape.rs):
// - its corner: 26 pt on macOS 26, 16 pt on 27 (--window-radius);
// - the sidebar: a floating panel inset 8 on macOS 26, edge to edge with a
//   thin line on 27, as Finder (html[data-sidebar="flush"]).
// The last answer is kept, so the next start draws the right shape before the
// app answers.
const KEY = 'protokol.windowShape';

interface WindowShape {
  radius: number;
  flushSidebar: boolean;
}

const valid = (s: unknown): s is WindowShape =>
  !!s &&
  typeof (s as WindowShape).radius === 'number' &&
  (s as WindowShape).radius > 0 &&
  (s as WindowShape).radius < 60 &&
  typeof (s as WindowShape).flushSidebar === 'boolean';

function apply(s: WindowShape) {
  const root = document.documentElement;
  root.style.setProperty('--window-radius', `${s.radius}px`);
  if (s.flushSidebar) root.dataset.sidebar = 'flush';
  else delete root.dataset.sidebar;
}

export const windowShapeBootScript = `(function(){try{var s=JSON.parse(localStorage.getItem('${KEY}')||'null');if(s&&s.radius>0&&s.radius<60){var r=document.documentElement;r.style.setProperty('--window-radius',s.radius+'px');if(s.flushSidebar===true)r.dataset.sidebar='flush';}}catch(e){}})();`;

export async function applyWindowShape(): Promise<void> {
  try {
    const s = await invoke<WindowShape>('window_shape');
    if (!valid(s)) return;
    apply(s);
    localStorage.setItem(KEY, JSON.stringify(s));
  } catch {
    // Outside the app (or an older core): keep the stylesheet's shape
  }
}

/** Where the content column starts: the sidebar's width (the user may drag
    it, lib/sidebarWidth.ts) plus its inset on both sides (8 for the floating
    panel, 0 edge to edge) */
export const contentLeft = (collapsed: boolean): string =>
  `calc(${collapsed ? 'var(--sidebar-collapsed-w, 80px)' : 'var(--sidebar-open-w, 212px)'} + 2 * var(--sidebar-inset, 8px))`;
