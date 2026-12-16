'use client';

import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { Loader2 } from 'lucide-react';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { toast } from '@/lib/notice';
import { documentSections, sectionPlain } from '@/lib/docSections';

/** Citadel connection as Settings shows it (src-tauri/src/citadel.rs, `ConnView`) */
export interface CitadelStatus {
  connected: boolean;
  server: string | null;
  /** Plain http to a server in the local network */
  unencrypted?: boolean;
  expires_at: string | null;
  checked_at: string | null;
  me: string | null;
  waiting: number;
  /** The pinned key of the server, «AB:CD:…» */
  fingerprint?: string | null;
  /** The server answered with another key than the pinned one: its fingerprint */
  cert_changed?: string | null;
  /** Saved as plain http, which this build does not speak */
  http_refused?: boolean;
}

/** api_citadel_connect fails with this prefix + fingerprint when no authority vouches for the server */
export const CITADEL_UNTRUSTED_PREFIX = 'citadel-untrusted-certificate:';

interface Block {
  name: string;
  text: string;
}

interface Person {
  speaker: string;
  text: string;
  chars: number;
  problem: string | null;
}

interface SendView {
  state: 'new' | 'sent' | 'waiting' | 'refused';
  sentAt: string | null;
  nextTryAt: string | null;
  keptAsEdited: number | null;
  lastError: string | null;
}

interface Preview {
  title: string;
  startedAt: string;
  endedAt: string;
  /** The recording's Google Meet call, sent as the meeting's link */
  link: string | null;
  people: Person[];
  skipped: string[];
  problems: string[];
  sent: SendView | null;
}

interface SendResult {
  state: 'sent' | 'waiting' | 'refused';
  message: string;
}

function when(t: string | null): string {
  if (!t) return '';
  const d = new Date(t);
  return Number.isNaN(d.getTime()) ? '' : d.toLocaleString('uk-UA', { day: '2-digit', month: '2-digit', year: 'numeric', hour: '2-digit', minute: '2-digit' });
}

function timeOnly(t: string): string {
  const d = new Date(t);
  return Number.isNaN(d.getTime()) ? '' : d.toLocaleTimeString('uk-UA', { hour: '2-digit', minute: '2-digit' });
}

/** Citadel's mark (two squares on a diagonal) in the text colour, so it suits
 * both themes; `moving`: the squares run round the corners while sending */
export function CitadelMark({ className, moving }: { className?: string; moving?: boolean }) {
  return (
    <svg className={`${className ?? ''} ${moving ? 'citadel-mark-moving' : ''}`} viewBox="0 0 149 150" fill="currentColor" aria-hidden="true">
      <rect className="citadel-sq-a" y="75.0024" width="74.3237" height="74.3237" />
      <rect className="citadel-sq-b" x="74.3237" y="0.678711" width="74.3237" height="74.3237" />
    </svg>
  );
}

const SENDING_EVENT = 'citadel-sending';
/** Two turns of the squares (globals.css: 1.6 s each) before the result is shown */
const MIN_TURNS_MS = 3200;

/** Whether a meeting is being sent now (the sheet tells the toolbar button) */
export function useCitadelSending(): boolean {
  const [on, setOn] = useState(false);
  useEffect(() => {
    const hear = (e: Event) => setOn(!!(e as CustomEvent<boolean>).detail);
    window.addEventListener(SENDING_EVENT, hear);
    return () => window.removeEventListener(SENDING_EVENT, hear);
  }, []);
  return on;
}

/** The people's blocks of the document, as «Копіювати» of a block gives them */
export function citadelBlocks(markdown: string): Block[] {
  return documentSections(markdown)
    .filter((s) => s.kind === 'speaker')
    .map((s) => ({ name: s.title, text: sectionPlain(s, false) }));
}

function lastSending(s: SendView | null): string | null {
  if (!s) return null;
  if (s.state === 'sent') return `Уже надіслано ${when(s.sentAt)}. Повторне надсилання оновить нараду в Citadel; тексти, виправлені там, залишаться як є`;
  if (s.state === 'waiting') return `Чекає на зв’язок${s.nextTryAt ? `, наступна спроба ${when(s.nextTryAt)}` : ''}${s.lastError ? ` · ${s.lastError}` : ''}`;
  if (s.state === 'refused' && s.lastError) return `Минулого разу: ${s.lastError}`;
  return null;
}

/**
 * The «Citadel» button of an approved document: one press sends. Each person's
 * block of the document goes as their text, under the name in the
 * document (Meet names never go). The window opens only when something
 * stands in the way (an unnamed speaker, no own name, a text too long, a
 * refusal); there the secretary sees who and what goes, then «Надіслати».
 */
export function CitadelSendSheet({ meetingId, open, onOpenChange, getMarkdown }: { meetingId: string; open: boolean; onOpenChange: (open: boolean) => void; getMarkdown: () => Promise<string> }) {
  const [blocks, setBlocks] = useState<Block[] | null>(null);
  const [preview, setPreview] = useState<Preview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [shown, setShown] = useState<string | null>(null);
  // One press: no window while the meeting is checked and sent; it shows only on a problem
  const [quiet, setQuiet] = useState(true);

  const send = async (b: Block[]) => {
    setBusy(true);
    setError(null);
    window.dispatchEvent(new CustomEvent(SENDING_EVENT, { detail: true }));
    const started = Date.now();
    try {
      const r = await invoke<SendResult>('api_citadel_send', { meetingId, blocks: b });
      // A fast server (local network) answers at once: the squares still make two full turns first
      const left = MIN_TURNS_MS - (Date.now() - started);
      if (left > 0) await new Promise((done) => setTimeout(done, left));
      if (r.state === 'sent') {
        toast.success(r.message);
        onOpenChange(false);
      } else if (r.state === 'waiting') {
        toast(r.message);
        onOpenChange(false);
      } else {
        setError(r.message);
        setQuiet(false);
      }
    } catch (e) {
      setError(`${e}`);
      setQuiet(false);
    } finally {
      setBusy(false);
      window.dispatchEvent(new CustomEvent(SENDING_EVENT, { detail: false }));
    }
  };

  useEffect(() => {
    if (!open) return;
    let gone = false;
    setPreview(null);
    setError(null);
    setShown(null);
    setQuiet(true);
    window.dispatchEvent(new CustomEvent(SENDING_EVENT, { detail: true }));
    (async () => {
      try {
        const b = citadelBlocks(await getMarkdown());
        const p = await invoke<Preview>('api_citadel_preview', { meetingId, blocks: b });
        if (gone) return;
        setBlocks(b);
        setPreview(p);
        const clean = p.people.length > 0 && p.problems.length === 0 && p.skipped.length === 0 && p.people.every((x) => !x.problem);
        if (clean) {
          await send(b);
          return;
        }
        setQuiet(false);
      } catch (e) {
        if (!gone) {
          setError(`${e}`);
          setQuiet(false);
        }
      }
      window.dispatchEvent(new CustomEvent(SENDING_EVENT, { detail: false }));
    })();
    return () => {
      gone = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, meetingId, getMarkdown]);

  const ready = !!preview && preview.problems.length === 0 && preview.people.every((p) => !p.problem);
  const previous = lastSending(preview?.sent ?? null);

  return (
    <Dialog open={open && !quiet} onOpenChange={(o) => !busy && onOpenChange(o)}>
      <DialogContent className="flex w-[min(640px,calc(100vw-48px))] max-w-none max-h-[86vh] flex-col gap-3 p-5 sm:max-w-none">
        <DialogHeader className="text-left space-y-1 pr-6">
          <DialogTitle>Надіслати в Citadel</DialogTitle>
          <DialogDescription className="text-[13px] leading-[1.45] text-gray-700">
            Кожна людина отримає в Citadel свій блок документа під своїм ім’ям. Імена з Google Meet не надсилаються. Нарада чекатиме в Citadel на перевірку.
          </DialogDescription>
        </DialogHeader>

        {!preview && !error && (
          <p className="flex items-center gap-2 text-[13px] text-[color:var(--muted-text)]">
            <Loader2 className="h-4 w-4 animate-spin" /> Підготовка…
          </p>
        )}

        {preview && (
          <>
            <p className="text-[12px] text-[color:var(--muted-text)]">
              {preview.title} · {new Date(preview.startedAt).toLocaleDateString('uk-UA')} {timeOnly(preview.startedAt)}–{timeOnly(preview.endedAt)} ·{' '}
              {preview.people.length} {preview.people.length === 1 ? 'людина' : preview.people.length > 1 && preview.people.length < 5 ? 'людини' : 'людей'}
              {preview.link ? ` · ${preview.link.replace('https://', '')}` : ''}
            </p>
            <div className="min-h-0 flex-1 overflow-y-auto rounded-[10px] bg-[var(--card-bg)]">
              {preview.people.map((p) => (
                <div
                  key={p.speaker}
                  className="border-b border-[color:var(--hairline,rgba(0,0,0,0.08))] px-3 py-2 last:border-b-0"
                  onClick={() => setShown(shown === p.speaker ? null : p.speaker)}
                >
                  <div className="flex items-baseline justify-between gap-3 cursor-default">
                    <span className="text-[13px] font-semibold">{p.speaker}</span>
                    <span className="flex-none text-[12px] text-[color:var(--muted-text)]">{p.chars.toLocaleString('uk-UA')} знаків</span>
                  </div>
                  {p.problem && <p className="text-[12px] text-red-600 dark:text-red-400">{p.problem}</p>}
                  <p className={`whitespace-pre-wrap text-[12px] leading-[1.45] text-[color:var(--muted-text)] ${shown === p.speaker ? '' : 'line-clamp-2'}`}>{p.text}</p>
                </div>
              ))}
            </div>
            {preview.skipped.length > 0 && (
              <p className="text-[12px] text-amber-700 dark:text-amber-400">
                Не буде надіслано, бо спікера не названо: {preview.skipped.join(', ')}. Назвіть їх у стенограмі й оновіть документ, якщо ці тексти потрібні.
              </p>
            )}
            {preview.problems.map((p) => (
              <p key={p} className="text-[12px] text-red-600 dark:text-red-400">
                {p}
              </p>
            ))}
            {previous && <p className="text-[12px] text-[color:var(--muted-text)]">{previous}</p>}
          </>
        )}

        {error && <p className="whitespace-pre-wrap text-[12px] text-red-600 dark:text-red-400">{error}</p>}

        <div className="flex justify-end gap-2">
          <button type="button" className="sheet-btn" disabled={busy} onClick={() => onOpenChange(false)}>
            Скасувати
          </button>
          <button type="button" className={`sheet-btn sheet-btn-blue inline-flex items-center gap-1.5 ${busy ? '' : 'disabled:opacity-50'}`} disabled={!ready || busy || !blocks} onClick={() => blocks && void send(blocks)}>
            <CitadelMark className="h-3.5 w-3.5" moving={busy} />
            {busy ? 'Надсилання…' : preview?.sent?.state === 'sent' ? 'Надіслати ще раз' : 'Надіслати'}
          </button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

/** Whether Citadel is connected, kept current while the page is open */
export function useCitadelConnected(): boolean {
  const [on, setOn] = useState(false);
  useEffect(() => {
    const read = () => void invoke<CitadelStatus>('api_citadel_status').then((s) => setOn(s.connected)).catch(() => setOn(false));
    read();
    window.addEventListener('focus', read);
    return () => window.removeEventListener('focus', read);
  }, []);
  return on;
}

/** A meeting that waited for the network went to Citadel, or was refused, by itself */
export function CitadelQueueNotices() {
  useEffect(() => {
    const off = listen<{ meetingId: string; state: string; message: string }>('citadel-queue-result', (e) => {
      if (e.payload.state === 'sent') toast.success(e.payload.message);
      else toast.error('Citadel не прийняв нараду', { description: e.payload.message });
    });
    return () => {
      void off.then((stop) => stop());
    };
  }, []);
  return null;
}
