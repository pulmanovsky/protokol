'use client';

import React, { useCallback, useRef } from 'react';
import {
  SIDEBAR_DEFAULT,
  SIDEBAR_MIN,
  saveSidebarWidth,
  showSidebarWidth,
  sidebarMaxNow,
} from '@/lib/sidebarWidth';

/** The open sidebar's right edge: drag to make it narrower or wider, double
    click for the standard width. Sits outside the panel (which clips its
    content) and straddles its edge: the thin line on macOS 27, the gap
    beside the floating panel on macOS 26. */
export function SidebarResizeHandle() {
  const drag = useRef<{ x0: number; w0: number; w: number; max: number } | null>(null);

  const onPointerDown = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    const aside = document.querySelector<HTMLElement>('aside.sidebar');
    if (!aside) return;
    e.preventDefault();
    const w0 = Math.round(aside.getBoundingClientRect().width);
    drag.current = { x0: e.clientX, w0, w: w0, max: sidebarMaxNow() };
    e.currentTarget.setPointerCapture(e.pointerId);
    // No easing while the edge follows the pointer; the resize cursor everywhere
    document.documentElement.classList.add('sidebar-resizing');
  }, []);

  const onPointerMove = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d) return;
    const w = Math.round(Math.max(SIDEBAR_MIN, Math.min(d.max, d.w0 + e.clientX - d.x0)));
    if (w === d.w) return;
    d.w = w;
    showSidebarWidth(w);
  }, []);

  const end = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d) return;
    drag.current = null;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
    document.documentElement.classList.remove('sidebar-resizing');
    if (d.w !== d.w0) saveSidebarWidth(d.w);
  }, []);

  const onDoubleClick = useCallback(() => {
    showSidebarWidth(SIDEBAR_DEFAULT);
    saveSidebarWidth(SIDEBAR_DEFAULT);
  }, []);

  return (
    <div
      className="sidebar-resize-handle no-drag"
      role="separator"
      aria-orientation="vertical"
      aria-label="Ширина бічної панелі"
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={end}
      onPointerCancel={end}
      onDoubleClick={onDoubleClick}
    />
  );
}
