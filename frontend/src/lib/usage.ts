/**
 * How the main window is used, for the report about the app
 * (src-tauri/src/chronicle.rs): seconds of active use per screen, presses
 * per button, dialogs closed within 3 seconds, and the last steps for the
 * window's state in a problem report.
 *
 * Only the interface's own words are sent on: the core keeps a label only if
 * it is written in the interface's code, so a meeting's title or a person's
 * name never gets into the report even when it is on a button.
 */
import { invoke } from '@tauri-apps/api/core';

/** Pages by their path; the words are written here so the core knows them */
const PAGES: Record<string, string> = {
  '/': 'Головна',
  '/meeting-details': 'Нарада',
  '/settings': 'Налаштування',
  '/calendar': 'Календар',
  '/protocols': 'Протоколи',
  '/templates': 'Шаблони',
};
const OTHER_PAGE = 'Інша сторінка';

/** Without a key or a press for this long, time does not count as use */
const IDLE_MS = 2 * 60 * 1000;
const QUICK_MS = 3000;
const SEND_MS = 30 * 1000;
const RECENT = 30;

type Counts = Map<string, number>;

const screens: Counts = new Map();
const presses: Counts = new Map();
const quickCloses: Counts = new Map();
const recent: { what: string; t: number }[] = [];
let lastInput = Date.now();
let screen = '';
let screenSince = Date.now();
let started = false;

function add(map: Counts, key: string, n = 1) {
  if (!key) return;
  map.set(key, (map.get(key) ?? 0) + n);
}

function remember(what: string) {
  if (!what) return;
  recent.push({ what, t: Date.now() });
  if (recent.length > RECENT) recent.shift();
}

function oneLine(s: string | null | undefined): string {
  return (s ?? '').split('\n')[0].trim().slice(0, 120);
}

function pageName(): string {
  const path = window.location.pathname.replace(/\/$/, '') || '/';
  return PAGES[path] ?? OTHER_PAGE;
}

function dialogName(d: Element): string {
  return oneLine(d.getAttribute('aria-label')) || oneLine(d.querySelector('h1, h2, h3, [data-dialog-title]')?.textContent);
}

function openDialogs(): Element[] {
  return Array.from(document.querySelectorAll('[role="dialog"], [role="alertdialog"]'));
}

function selectedTabs(): string[] {
  const root = openDialogs().pop() ?? document;
  return Array.from(root.querySelectorAll('[role="tab"][aria-selected="true"]'))
    .map((t) => oneLine(t.getAttribute('title')) || oneLine(t.getAttribute('aria-label')) || oneLine((t as HTMLElement).innerText))
    .filter(Boolean)
    .slice(0, 2);
}

/** «Нарада · Стенограма», «Нарада · Спікери · Усі спікери» */
function currentScreen(): string {
  const dialogs = openDialogs();
  const top = dialogs.length ? dialogName(dialogs[dialogs.length - 1]) : '';
  return [pageName(), top, ...selectedTabs()].filter(Boolean).join(' · ');
}

function labelOf(el: Element): string {
  const own = oneLine(el.getAttribute('aria-label'));
  if (own) return own;
  const text = oneLine((el as HTMLElement).innerText);
  if (text) return text;
  return oneLine(el.getAttribute('title'));
}

const CLICKABLE = 'button, [role="button"], [role="tab"], [role="menuitem"], [role="switch"], [role="option"], a, summary, input[type="checkbox"], input[type="radio"], select';

function onPress(e: Event) {
  lastInput = Date.now();
  const el = (e.target as Element | null)?.closest?.(CLICKABLE);
  if (!el) return;
  const label = labelOf(el);
  add(presses, label);
  remember(label);
}

const KEY_NAMES: Record<string, string> = { ArrowUp: '↑', ArrowDown: '↓', ArrowLeft: '←', ArrowRight: '→', Enter: '⏎', Backspace: '⌫', ' ': '␣' };

function onKey(e: KeyboardEvent) {
  lastInput = Date.now();
  if (!e.metaKey && !e.ctrlKey && !e.altKey) return;
  if (['Meta', 'Control', 'Alt', 'Shift'].includes(e.key)) return;
  const key = KEY_NAMES[e.key] ?? (e.code.startsWith('Key') ? e.code.slice(3) : e.key.length === 1 ? e.key.toUpperCase() : '');
  if (!key) return;
  const combo = `${e.ctrlKey ? '⌃' : ''}${e.altKey ? '⌥' : ''}${e.shiftKey ? '⇧' : ''}${e.metaKey ? '⌘' : ''}${key}`;
  add(presses, combo);
  remember(combo);
}

// Dialogs open and closed: those closed within 3 seconds are counted
const opened = new Map<Element, { name: string; at: number }>();
function watchDialogs() {
  const now = Date.now();
  const present = new Set(openDialogs());
  for (const d of present) if (!opened.has(d)) opened.set(d, { name: dialogName(d), at: now });
  for (const [d, o] of opened) {
    if (present.has(d)) continue;
    opened.delete(d);
    if (now - o.at < QUICK_MS) add(quickCloses, o.name);
  }
}

function tick() {
  const now = Date.now();
  const name = currentScreen();
  if (name !== screen) {
    screen = name;
    screenSince = now;
    remember(name);
  }
  const active = document.visibilityState === 'visible' && document.hasFocus() && now - lastInput < IDLE_MS;
  if (active) add(screens, screen);
}

function send() {
  if (!screens.size && !presses.size && !quickCloses.size) return;
  const usage = { screens: [...screens], presses: [...presses], quick_closes: [...quickCloses] };
  screens.clear();
  presses.clear();
  quickCloses.clear();
  void invoke('api_usage', { usage }).catch(() => {});
}

/** Starts counting in this window (once); returns nothing to stop: it runs while the window lives */
export function startUsage() {
  if (started || typeof window === 'undefined') return;
  started = true;
  document.addEventListener('click', onPress, true);
  document.addEventListener('keydown', onKey, true);
  document.addEventListener('mousemove', () => (lastInput = Date.now()), { passive: true });
  document.addEventListener('wheel', () => (lastInput = Date.now()), { passive: true });
  new MutationObserver(watchDialogs).observe(document.body, { childList: true, subtree: true });
  window.setInterval(tick, 1000);
  window.setInterval(send, SEND_MS);
  window.addEventListener('beforeunload', send);
}

/** The window as it is now, for a problem report (the core keeps only the interface's words) */
export function windowSnapshot() {
  const now = Date.now();
  return {
    screen: currentScreen(),
    tab: selectedTabs()[0] ?? '',
    dialogs: openDialogs().map(dialogName).filter(Boolean),
    width: window.innerWidth,
    height: window.innerHeight,
    seconds_on_screen: Math.round((now - screenSince) / 1000),
    recent: recent.map((r) => ({ what: r.what, ago: Math.round((now - r.t) / 1000) })).reverse(),
  };
}

/** What is counted so far goes to the core now (before a report is put together) */
export function sendUsageNow() {
  send();
}
