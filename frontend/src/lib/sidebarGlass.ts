import { invoke } from '@tauri-apps/api/core';
import { SIDEBAR_MAX } from '@/lib/sidebarWidth';

// On macOS 27 the glass under the sidebar is the system's own view under the
// page (window_shape.rs sidebar_glass), and it has to be as wide as the
// sidebar the page draws. While that width changes (the edge is dragged, the
// panel closes or opens) the glass is as wide as it can get and the page
// covers the rest, so no bare strip shows between the two; once the panel
// stands still the glass takes its exact width.
const SETTLED_MS = 250;

export function followSidebarWidth(panel: HTMLElement): () => void {
  let sent = 0;
  let timer = 0;
  const send = (width: number) => {
    if (width <= 0 || width === sent) return;
    sent = width;
    invoke('sidebar_glass_width', { width }).catch(() => {});
  };
  const now = () => panel.getBoundingClientRect().width;
  send(now());
  const observer = new ResizeObserver(() => {
    if (now() === sent) return;
    send(SIDEBAR_MAX);
    window.clearTimeout(timer);
    timer = window.setTimeout(() => send(now()), SETTLED_MS);
  });
  observer.observe(panel);
  return () => {
    observer.disconnect();
    window.clearTimeout(timer);
  };
}
