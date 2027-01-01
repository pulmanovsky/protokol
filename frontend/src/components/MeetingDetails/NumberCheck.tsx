'use client';

import { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { invoke } from '@tauri-apps/api/core';
import { journalFailure } from '@/lib/journal';

/** A number of the document not found in the transcript (places in the bullet's text) */
interface Issue {
  start: number;
  end: number;
  text: string;
  fix?: string | null;
  /** The transcript itself has it both ways near this point */
  mixed?: boolean;
  /** Said, but of another thing: beside it the speech counts this thing otherwise */
  other?: boolean;
}

interface Marked {
  range: Range;
  issue: Issue;
  blockText: string;
}

const HIGHLIGHT = 'num-missing';

/** The moment a bullet points to: its own ⟨mm:ss⟩, else its «ВИСТУПИЛИ» block's [mm:ss] */
function secondsOf(block: Element): number | null {
  const own = (block.textContent ?? '').match(/⟨(\d{1,2}):(\d{2})⟩/);
  if (own) return Number(own[1]) * 60 + Number(own[2]);
  let prev = block.closest('.bn-block-outer')?.previousElementSibling as Element | null;
  for (let k = 0; prev && k < 40; k++, prev = prev.previousElementSibling) {
    const m = (prev.textContent ?? '').match(/ВИСТУПИЛИ:.*?\[(\d{1,2}):(\d{2})/);
    if (m) return Number(m[1]) * 60 + Number(m[2]);
  }
  return null;
}

/** A Range over chars `start..end` of an element's text */
function rangeOf(el: Element, start: number, end: number): Range | null {
  const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
  let seen = 0;
  let from: [Node, number] | null = null;
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    // Offsets come in chars (code points), DOM offsets in UTF-16 units
    const text = node.textContent ?? '';
    const chars = Array.from(text);
    const units = (n: number) => chars.slice(0, n).join('').length;
    if (!from && start < seen + chars.length) from = [node, units(start - seen)];
    if (from && end <= seen + chars.length) {
      const r = document.createRange();
      r.setStart(from[0], from[1]);
      r.setEnd(node, units(end - seen));
      return r;
    }
    seen += chars.length;
  }
  return null;
}

/**
 * Numbers of the document checked against the transcript: one not said, or
 * said of another thing («У стенограмі тут інша кількість»), is marked amber,
 * with «Замінити на …» when the transcript has a likely original. Nothing is
 * changed on its own.
 */
export function useNumberCheck(
  docRef: React.RefObject<HTMLDivElement | null>,
  meetingId: string,
  active: boolean,
  replace: (blockText: string, from: string, to: string) => boolean,
  /** The document as loaded: another one is checked again from the start */
  loaded?: unknown,
) {
  const [count, setCount] = useState(0);
  const [hover, setHover] = useState<{ x: number; y: number; m: Marked } | null>(null);
  const marked = useRef<Marked[]>([]);
  const overPopover = useRef(false);
  const onNumber = useRef(false);

  useEffect(() => {
    if (!active) return;
    let alive = true;
    let timer: number | undefined;
    const highlights = (CSS as unknown as { highlights?: Map<string, unknown> }).highlights;
    const HighlightCtor = (window as unknown as { Highlight?: new (...r: Range[]) => unknown }).Highlight;
    const run = async () => {
      const root = docRef.current;
      if (!root) return;
      watch(root);
      const blocks = Array.from(root.querySelectorAll('.bn-block-content[data-content-type="bulletListItem"], .bn-block-content[data-content-type="numberedListItem"]'));
      const bullets = blocks.map((b) => ({ text: b.textContent ?? '', seconds: secondsOf(b) }));
      let found: Issue[][] = [];
      try {
        found = await invoke<Issue[][]>('api_check_document_numbers', { meetingId, bullets });
      } catch (e) {
        journalFailure('number check', e, 'main window /meeting-details');
        return;
      }
      if (!alive) return;
      const next: Marked[] = [];
      found.forEach((issues, i) => {
        const block = blocks[i];
        if (!block || (block.textContent ?? '') !== bullets[i].text) return;
        for (const issue of issues) {
          const range = rangeOf(block, issue.start, issue.end);
          if (range) next.push({ range, issue, blockText: bullets[i].text });
        }
        // Without the highlight API (older macOS): the bullet is tinted instead
        if (!highlights) block.classList.toggle('num-missing-block', issues.length > 0);
      });
      marked.current = next;
      setCount(next.length);
      if (highlights && HighlightCtor) {
        if (next.length) highlights.set(HIGHLIGHT, new HighlightCtor(...next.map((m) => m.range)));
        else highlights.delete(HIGHLIGHT);
      }
    };
    const check = () =>
      run().catch((e) => journalFailure('number check (page)', e, 'main window /meeting-details'));
    // 700 ms after the last change, and at least every 3 s while changes go on
    let waitingSince = 0;
    const later = () => {
      window.clearTimeout(timer);
      const now = Date.now();
      if (!waitingSince) waitingSince = now;
      const wait = Math.max(0, Math.min(700, waitingSince + 3000 - now));
      timer = window.setTimeout(() => {
        waitingSince = 0;
        void check();
      }, wait);
    };
    // Changes of the document's text are watched on the element shown now
    // (it may come later than this hook, or be drawn anew)
    const observer = new MutationObserver(later);
    let watched: HTMLElement | null = null;
    const watch = (root: HTMLElement | null) => {
      if (!root || root === watched) return;
      observer.disconnect();
      observer.observe(root, { childList: true, subtree: true, characterData: true });
      watched = root;
    };
    watch(docRef.current);
    later();
    // Once more a little later, whatever the editor did meanwhile: a document
    // opened straight on this step was once left unchecked
    const again = window.setTimeout(() => void check(), 3000);
    // Hovering a marked number: what is wrong, and the fix when there is one
    const onMove = (e: MouseEvent) => {
      if (overPopover.current) return;
      const hit = marked.current.find((m) => {
        for (const r of Array.from(m.range.getClientRects())) {
          if (e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top - 2 && e.clientY <= r.bottom + 2) return true;
        }
        return false;
      });
      onNumber.current = !!hit;
      if (hit) {
        const r = hit.range.getBoundingClientRect();
        setHover((h) => (h?.m === hit ? h : { x: r.left, y: r.bottom + 6, m: hit }));
      } else {
        // A moment to reach the popover
        window.setTimeout(() => {
          if (!overPopover.current && !onNumber.current) setHover(null);
        }, 350);
      }
    };
    // On the whole page: the document's element may be drawn anew
    window.addEventListener('mousemove', onMove);
    return () => {
      alive = false;
      window.clearTimeout(timer);
      window.clearTimeout(again);
      observer.disconnect();
      window.removeEventListener('mousemove', onMove);
      highlights?.delete(HIGHLIGHT);
      marked.current = [];
      setHover(null);
    };
  }, [active, meetingId, docRef, loaded]);

  const popover =
    hover &&
    createPortal(
      <div
        className="num-popover"
        role="tooltip"
        style={{ position: 'fixed', left: Math.max(8, Math.min(hover.x, window.innerWidth - 240)), top: Math.min(hover.y, window.innerHeight - 70) }}
        onMouseEnter={() => (overPopover.current = true)}
        onMouseLeave={() => {
          overPopover.current = false;
          setHover(null);
        }}
      >
        <span>{hover.m.issue.mixed ? 'У стенограмі записано по-різному' : hover.m.issue.other ? 'У стенограмі тут інша кількість' : 'Немає в стенограмі'}</span>
        {hover.m.issue.fix && (
          <button
            type="button"
            onClick={() => {
              const fix = hover.m.issue.fix!;
              if (replace(hover.m.blockText, hover.m.issue.text, fix)) setHover(null);
            }}
          >
            Замінити на {hover.m.issue.fix}
          </button>
        )}
      </div>,
      document.body,
    );

  return { count, popover };
}
