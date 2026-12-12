'use client';

import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { CheckCircle2, ChevronDown, ChevronRight, Circle, FileText, FolderOpen, ImagePlus, Loader2, Share, X, XCircle } from 'lucide-react';
import { toast } from '@/lib/notice';
import { readModels } from '@/lib/feedback';
import { fromBase64, fromBlob, mimeOf, reportDrop, type ReportImage } from '@/lib/reportImages';

/**
 * «Надіслати звіт»: one form for a problem, an idea or just how the app works.
 * The report is put together on this Mac (src-tauri/src/report.rs) and every
 * file can be opened first. With a report server connected
 * (src-tauri/src/report_send.rs) «Надіслати» encrypts it here and sends it,
 * showing each step and how it ended; without one the form offers to connect
 * it, and the report can always be saved as a file instead.
 */

interface ReportFile {
  name: string;
  bytes: number;
  about: string;
}

interface Prepared {
  code: string;
  files: ReportFile[];
}

interface Saved {
  path: string;
  code: string;
  bytes: number;
}

/** Settings → «Сервер звітів» (report_send.rs) */
export interface Delivery {
  connected: boolean;
  server: string | null;
  label: string | null;
  weekly: boolean;
  last_sent: string | null;
  last_weekly: string | null;
  last_error: string | null;
}

interface SavedAndSent extends Saved {
  sent_at: string | null;
  error: string | null;
}

export function serverName(d: Delivery | null): string {
  return d?.label || d?.server || 'сервер звітів';
}

interface MeetingItem {
  id: string;
  title: string;
  created_at?: string;
}

/** Files written only when the report is saved */
const WRITTEN_ON_SAVE = new Set(['опис.txt', 'зміст.txt']);
const MAX_IMAGES = 10;

export function sizeText(bytes: number): string {
  if (bytes < 1024) return `${bytes} Б`;
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} КБ`;
  return `${(bytes / 1024 / 1024).toFixed(1).replace('.', ',')} МБ`;
}

function clock(iso: string | null | undefined): string {
  const d = iso ? new Date(iso) : new Date();
  return Number.isNaN(d.getTime()) ? '' : d.toLocaleTimeString('uk-UA', { hour: '2-digit', minute: '2-digit' });
}

/** The meeting open in the main window, if any */
function openMeetingId(): string {
  if (typeof window === 'undefined' || !window.location.pathname.startsWith('/meeting-details')) return '';
  return new URLSearchParams(window.location.search).get('id') ?? '';
}

function meetingLabel(m: MeetingItem): string {
  const when = m.created_at ? new Date(m.created_at) : null;
  const date = when && !Number.isNaN(when.getTime()) ? when.toLocaleString('uk-UA', { day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit' }) : '';
  return [m.title || 'Без назви', date].filter(Boolean).join(' · ');
}

type StepState = 'wait' | 'run' | 'ok' | 'fail';
interface Steps {
  prepare: StepState;
  encrypt: StepState;
  send: StepState;
  attempt: number;
}
const FRESH: Steps = { prepare: 'run', encrypt: 'wait', send: 'wait', attempt: 1 };

function StepRow({ state, text }: { state: StepState; text: string }) {
  return (
    <div className="flex items-center gap-2.5 text-[13px]">
      {state === 'ok' ? (
        <CheckCircle2 className="h-4 w-4 flex-none text-[color:var(--green-text)]" aria-hidden="true" />
      ) : state === 'run' ? (
        <Loader2 className="h-4 w-4 flex-none animate-spin text-[color:var(--blue)]" aria-hidden="true" />
      ) : state === 'fail' ? (
        <XCircle className="h-4 w-4 flex-none text-[color:hsl(var(--destructive))]" aria-hidden="true" />
      ) : (
        <Circle className="h-4 w-4 flex-none text-[color:var(--muted-text)]" aria-hidden="true" />
      )}
      <span className={state === 'wait' ? 'text-[color:var(--muted-text)]' : ''}>{text}</span>
    </div>
  );
}

interface Props {
  /** Opened as «Звіт про роботу програми», not from a problem: no window state goes in */
  general: boolean;
  /** The window before the dialog covered it (lib/usage.ts) */
  snapshot: unknown;
  /** The one field: what happened or what to improve (optional) */
  what: string;
  setWhat: (v: string) => void;
  onClose: () => void;
  /** «Створити публічне звернення на GitHub»: the same words, no journal */
  onPublic: () => void;
}

export function ProblemReport({ general, snapshot, what, setWhat, onClose, onPublic }: Props) {
  const [wholeJournal, setWholeJournal] = useState(false);
  const [meetings, setMeetings] = useState<MeetingItem[]>([]);
  const [meetingId, setMeetingId] = useState<string>(openMeetingId);
  const [prepared, setPrepared] = useState<Prepared | null>(null);
  const [preparing, setPreparing] = useState(true);
  const [delivery, setDelivery] = useState<Delivery | null>(null);
  const [images, setImages] = useState<ReportImage[]>([]);
  const [showFiles, setShowFiles] = useState(false);
  const [code, setCode] = useState('');
  const [connecting, setConnecting] = useState(false);
  const [phase, setPhase] = useState<'form' | 'sending' | 'result' | 'saved'>('form');
  const [steps, setSteps] = useState<Steps>(FRESH);
  const [waitingToSend, setWaitingToSend] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saved, setSaved] = useState<Saved | null>(null);
  const [result, setResult] = useState<SavedAndSent | null>(null);
  const [triedAt, setTriedAt] = useState<string | null>(null);
  /** Bumped to put the files together once more after a failure */
  const [again, setAgain] = useState(0);
  const codeRef = useRef<string | null>(null);
  const savedRef = useRef(false);
  const shareRef = useRef<HTMLButtonElement>(null);
  const pickRef = useRef<HTMLInputElement>(null);

  // A problem described or marked: a problem report; otherwise about the work
  const kindGeneral = general && !what.trim();

  useEffect(() => {
    void invoke<Delivery>('api_report_delivery')
      .then(setDelivery)
      .catch(() => setDelivery(null));
    void invoke<MeetingItem[]>('api_get_meetings')
      .then((list) => setMeetings([...(list ?? [])].sort((a, b) => (b.created_at ?? '').localeCompare(a.created_at ?? '')).slice(0, 30)))
      .catch(() => setMeetings([]));
  }, []);

  // The files are put together again whenever the meeting or the journal choice changes
  useEffect(() => {
    let alive = true;
    setPreparing(true);
    // The old files are deleted below: nothing may be sent from them meanwhile
    setPrepared(null);
    (async () => {
      const models = await readModels();
      const before = codeRef.current;
      if (before) void invoke('api_report_discard', { code: before }).catch(() => {});
      codeRef.current = null;
      try {
        const p = await invoke<Prepared>('api_report_prepare', { meetingId: meetingId || null, models: models || null, wholeJournal, window: general ? null : snapshot });
        if (!alive) {
          void invoke('api_report_discard', { code: p.code }).catch(() => {});
          return;
        }
        codeRef.current = p.code;
        setPrepared(p);
      } catch (e) {
        if (alive) toast.error('Не вдалося зібрати файли звіту', { description: `${e}` });
      } finally {
        if (alive) setPreparing(false);
      }
    })();
    return () => {
      alive = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [meetingId, wholeJournal, again]);

  // Closed without saving: the gathered files are deleted
  useEffect(
    () => () => {
      if (!savedRef.current && codeRef.current) void invoke('api_report_discard', { code: codeRef.current }).catch(() => {});
    },
    [],
  );

  const addImages = useCallback(async (make: Array<() => Promise<ReportImage>>) => {
    for (const one of make) {
      try {
        const img = await one();
        setImages((list) => (list.length >= MAX_IMAGES ? list : [...list, img]));
      } catch (e) {
        toast.error('Знімок не додано', { description: e instanceof Error ? e.message : `${e}` });
      }
    }
  }, []);

  // ⌘V of a picture and pictures dropped on the window go into the report while the form is open
  useEffect(() => {
    if (phase !== 'form') return;
    const onPaste = (e: ClipboardEvent) => {
      const files = Array.from(e.clipboardData?.files ?? []).filter((f) => f.type.startsWith('image/'));
      if (!files.length) return;
      e.preventDefault();
      void addImages(files.map((f) => () => fromBlob(f)));
    };
    document.addEventListener('paste', onPaste);
    reportDrop.take = (paths) => {
      const pictures = paths.filter((p) => mimeOf(p));
      if (pictures.length < paths.length) toast.error('Можна додати лише зображення');
      void addImages(pictures.map((p) => async () => fromBase64(await invoke<string>('api_report_dropped_image', { path: p }), mimeOf(p) ?? 'image/png')));
    };
    return () => {
      document.removeEventListener('paste', onPaste);
      reportDrop.take = null;
    };
  }, [phase, addImages]);

  /** The screenshots go into the prepared report just before it is saved */
  const putImages = async (reportCode: string) => {
    for (const img of images) await invoke('api_report_add_image', { code: reportCode, data: img.data });
  };

  const sendNow = useCallback(async () => {
    const p = prepared;
    if (!p) return;
    setWaitingToSend(false);
    try {
      await putImages(p.code);
      const s = await invoke<SavedAndSent>('api_report_save_and_send', { code: p.code, doing: '', what, expected: '', meetingId: meetingId || null, general: kindGeneral });
      savedRef.current = true;
      setResult(s);
      setTriedAt(new Date().toISOString());
    } catch (e) {
      setResult({ path: '', code: p.code, bytes: 0, sent_at: null, error: `${e}` });
      setTriedAt(new Date().toISOString());
    }
    setPhase('result');
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [prepared, what, meetingId, kindGeneral, images]);

  // «Надіслати» pressed while the report is still being put together: it goes as soon as it is ready
  useEffect(() => {
    if (!waitingToSend || preparing) return;
    if (prepared) {
      void sendNow();
      return;
    }
    // Putting it together failed: say so instead of waiting for ever
    setWaitingToSend(false);
    setSteps((s) => ({ ...s, prepare: 'fail' }));
    setResult({ path: '', code: '', bytes: 0, sent_at: null, error: 'Не вдалося зібрати файли звіту. Спробуйте ще раз або збережіть звіт файлом.' });
    setTriedAt(new Date().toISOString());
    setPhase('result');
  }, [waitingToSend, preparing, prepared, sendNow]);

  // The core says where the sending is
  useEffect(() => {
    if (phase !== 'sending') return;
    let un: (() => void) | undefined;
    let alive = true;
    void listen<{ step: string; attempt: number }>('report-send-step', (e) => {
      const { step, attempt } = e.payload;
      setSteps((s) => {
        if (step === 'encrypt') return { ...s, prepare: 'ok', encrypt: 'run' };
        if (step === 'send') return { ...s, prepare: 'ok', encrypt: 'ok', send: 'run', attempt: 1 };
        if (step === 'retry') return { ...s, send: 'run', attempt };
        if (step === 'done') return { ...s, send: 'ok' };
        if (step === 'failed') return { ...s, send: s.send === 'wait' ? s.send : 'fail' };
        return s;
      });
    }).then((f) => {
      if (alive) un = f;
      else f();
    });
    return () => {
      alive = false;
      un?.();
    };
  }, [phase]);

  const send = () => {
    setSteps(FRESH);
    setPhase('sending');
    if (preparing || !prepared) setWaitingToSend(true);
    else void sendNow();
  };

  const sendAgain = async () => {
    if (!result?.path) return;
    setSteps({ prepare: 'ok', encrypt: 'run', send: 'wait', attempt: 1 });
    setPhase('sending');
    try {
      const r = await invoke<{ at: string; bytes: number }>('api_report_send', { path: result.path, general: kindGeneral });
      setResult({ ...result, sent_at: r.at, error: null });
    } catch (e) {
      setResult({ ...result, sent_at: null, error: `${e}` });
    }
    setTriedAt(new Date().toISOString());
    setPhase('result');
  };

  const connect = async () => {
    setConnecting(true);
    try {
      const d = await invoke<Delivery>('api_report_delivery_connect', { code: code.trim() });
      setDelivery(d);
      setCode('');
      toast.success('Сервер звітів підключено', { description: serverName(d) });
    } catch (e) {
      toast.error('Сервер не підключено', { description: `${e}` });
    } finally {
      setConnecting(false);
    }
  };

  // «Зберегти» pressed while the report is still being put together: it is saved as soon as it is ready
  const [waitingToSave, setWaitingToSave] = useState(false);
  useEffect(() => {
    if (!waitingToSave || preparing) return;
    setWaitingToSave(false);
    if (prepared) void save();
    else toast.error('Звіт не збережено', { description: 'Не вдалося зібрати файли звіту. Спробуйте ще раз.' });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [waitingToSave, preparing, prepared]);

  const save = async () => {
    if (preparing || !prepared) {
      setWaitingToSave(true);
      return;
    }
    setSaving(true);
    try {
      await putImages(prepared.code);
      const s = await invoke<Saved>('api_report_save', { code: prepared.code, doing: '', what, expected: '', meetingId: meetingId || null });
      savedRef.current = true;
      setSaved(s);
      setPhase('saved');
    } catch (e) {
      toast.error('Звіт не збережено', { description: `${e}` });
    } finally {
      setSaving(false);
    }
  };

  const reveal = (path: string) => void invoke('api_report_reveal', { path }).catch((e) => toast.error(`${e}`));

  const share = () => {
    if (!saved) return;
    const r = shareRef.current?.getBoundingClientRect();
    void invoke('api_report_share', { path: saved.path, x: r?.left ?? 0, y: r?.top ?? 0, width: r?.width ?? 1, height: r?.height ?? 1 }).catch((e) => toast.error(`${e}`));
  };

  if (phase === 'sending') {
    const sendText = steps.attempt > 1 ? `Надсилання на сервер, спроба ${steps.attempt} з 3` : 'Надсилання на сервер';
    return (
      <>
        <div className="flex flex-col gap-3 py-1" aria-live="polite">
          <p className="text-[13px] font-semibold">Звіт надсилається…</p>
          <StepRow state={steps.prepare} text={waitingToSend ? 'Підготовка звіту: збирання журналу' : 'Підготовка звіту'} />
          <StepRow state={steps.encrypt} text="Шифрування на цьому Mac" />
          <StepRow state={steps.send} text={sendText} />
          <p className="text-xs text-[color:var(--muted-text)]">Вікно можна не закривати: тут буде видно, чи звіт дійшов.</p>
        </div>
        <div className="flex items-center gap-2 pt-1">
          <span className="flex-1" />
          <button type="button" className="accent-button opacity-60 ctl-28" disabled>
            Готово
          </button>
        </div>
      </>
    );
  }

  if (phase === 'result' && result) {
    const ok = !!result.sent_at;
    return (
      <>
        <div className="flex flex-col gap-3 text-[13px] leading-relaxed py-1" aria-live="polite">
          {ok ? (
            <p className="flex items-center gap-2 font-semibold">
              <CheckCircle2 className="h-4 w-4 flex-none text-[color:var(--green-text)]" aria-hidden="true" />
              Звіт надіслано о {clock(result.sent_at)}
            </p>
          ) : (
            <>
              <p className="flex items-center gap-2 font-semibold">
                <XCircle className="h-4 w-4 flex-none text-[color:hsl(var(--destructive))]" aria-hidden="true" />
                Звіт не надіслано
              </p>
              <p>{result.error}</p>
              <p className="text-xs text-[color:var(--muted-text)]">Спроба о {clock(triedAt)}.</p>
            </>
          )}
          {result.path && (
            <div className="settings-list">
              <div className="flex items-center gap-2.5 px-3 py-2.5">
                <FileText className="h-4 w-4 flex-none text-[color:var(--muted-text)]" aria-hidden="true" />
                <span className="min-w-0 flex-1 break-words">ЗВ-{result.code}</span>
                <span className="text-xs text-[color:var(--muted-text)]">{sizeText(result.bytes)}</span>
              </div>
            </div>
          )}
          <p className="text-[color:var(--muted-text)]">
            {ok
              ? `Звіт зашифровано на цьому Mac і надіслано: ${serverName(delivery)}. Копія лишається на цьому Mac, видно, що саме пішло.`
              : result.path
                ? 'Звіт збережено на цьому Mac. Його можна надіслати ще раз або передати файлом.'
                : ''}
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2 pt-1">
          {result.path && (
            <button type="button" className="settings-button inline-flex items-center gap-1.5" onClick={() => reveal(result.path)}>
              <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
              Показати у Finder
            </button>
          )}
          <span className="flex-1" />
          {!ok && result.path && (
            <button type="button" className="settings-button" onClick={() => void sendAgain()}>
              Спробувати ще раз
            </button>
          )}
          {!ok && !result.path && (
            <button
              type="button"
              className="settings-button"
              onClick={() => {
                setResult(null);
                setAgain((n) => n + 1);
                setPhase('form');
              }}
            >
              Назад до форми
            </button>
          )}
          <button type="button" className="accent-button ctl-28" onClick={onClose}>
            Готово
          </button>
        </div>
      </>
    );
  }

  if (phase === 'saved' && saved) {
    const fileName = saved.path.split('/').pop() ?? '';
    return (
      <>
        <div className="flex flex-col gap-3 text-[13px] leading-relaxed py-1">
          <p className="font-semibold">Звіт збережено на робочому столі</p>
          <div className="settings-list">
            <div className="flex items-center gap-2.5 px-3 py-2.5">
              <FileText className="h-4 w-4 flex-none text-[color:var(--muted-text)]" aria-hidden="true" />
              <span className="min-w-0 flex-1 break-words">{fileName}</span>
              <span className="text-xs text-[color:var(--muted-text)]">{sizeText(saved.bytes)}</span>
            </div>
          </div>
          <p>Передайте цей файл тому, хто супроводжує Протокол, зручним способом: Signal, пошта або флешка.</p>
        </div>
        <div className="flex flex-wrap items-center gap-2 pt-1">
          <button type="button" className="settings-button inline-flex items-center gap-1.5" onClick={() => reveal(saved.path)}>
            <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
            Показати у Finder
          </button>
          <button ref={shareRef} type="button" className="settings-button inline-flex items-center gap-1.5" onClick={share}>
            <Share className="h-3.5 w-3.5" aria-hidden="true" />
            Поділитися…
          </button>
          <span className="flex-1" />
          <button type="button" className="accent-button ctl-28" onClick={onClose}>
            Готово
          </button>
        </div>
      </>
    );
  }

  const files = prepared?.files ?? [];
  const total = files.reduce((n, f) => n + f.bytes, 0) + images.reduce((n, i) => n + i.bytes, 0);
  const connected = !!delivery?.connected;

  return (
    <>
      <div className="scroll-fade min-h-0 flex-1 overflow-y-auto custom-scrollbar -mx-1 px-1 pb-5">
        <div className="flex flex-col gap-4">
          <p className="text-[13px] leading-relaxed text-[color:var(--muted-text)]">
            Як працює програма, помилки і журнал. Без звуку, текстів стенограм і документів, назв нарад та імен.
          </p>

          <label className="flex flex-col gap-1.5 text-[13px] font-semibold">
            <span>
              Що сталося або що покращити? <span className="font-normal text-[color:var(--muted-text)]">Необов'язково</span>
            </span>
            <textarea
              className="min-h-[84px] rounded-[6px] px-2 py-1.5 text-[13px] font-normal leading-relaxed"
              value={what}
              placeholder="Що робили, що мало статися і що сталося натомість. Або що зручно було б змінити."
              onChange={(e) => setWhat(e.target.value)}
              autoFocus
            />
          </label>

          <div className="flex flex-col gap-2">
            <span className="text-[13px] font-semibold">
              Знімки екрана{' '}
              <span className="font-normal text-[color:var(--muted-text)]">{images.length ? `${images.length} з ${MAX_IMAGES}` : 'можна кілька'}</span>
            </span>
            <div className="flex flex-wrap gap-2.5">
              {images.map((img, i) => (
                <div key={img.id} className="relative h-[72px] w-[112px] overflow-hidden rounded-[10px] bg-[var(--control-fill)] ring-1 ring-[var(--hairline)]">
                  {/* eslint-disable-next-line @next/next/no-img-element */}
                  <img src={img.url} alt={`Знімок ${i + 1}`} className="h-full w-full object-cover" />
                  <button
                    type="button"
                    aria-label={`Прибрати знімок ${i + 1}`}
                    className="absolute right-1 top-1 flex h-[22px] w-[22px] items-center justify-center rounded-full bg-black/60 text-white"
                    onClick={() => setImages((list) => list.filter((x) => x.id !== img.id))}
                  >
                    <X className="h-3 w-3" aria-hidden="true" />
                  </button>
                </div>
              ))}
              {images.length < MAX_IMAGES && (
                <button
                  type="button"
                  className="flex h-[72px] w-[132px] flex-col items-center justify-center gap-0.5 rounded-[10px] border-[1.5px] border-dashed border-[var(--card-border)] text-xs hover:bg-[var(--hover)]"
                  onClick={() => pickRef.current?.click()}
                >
                  <ImagePlus className="h-4 w-4" aria-hidden="true" />
                  <span>Додати знімок</span>
                  <span className="text-[color:var(--muted-text)]">перетягніть або ⌘V</span>
                </button>
              )}
              <input
                ref={pickRef}
                type="file"
                accept="image/*"
                multiple
                hidden
                onChange={(e) => {
                  const list = Array.from(e.target.files ?? []);
                  e.target.value = '';
                  void addImages(list.map((f) => () => fromBlob(f)));
                }}
              />
            </div>
            {images.length > 0 && (
              <p className="rounded-[10px] bg-[rgba(255,159,10,0.14)] px-3 py-2 text-xs leading-relaxed text-[#9a5a00] dark:text-[#ffcf8a]">
                На знімках можуть бути імена й тексти нарад. Програма їх не приховує: додавайте лише те, що можна показати.
              </p>
            )}
          </div>

          <label className="flex flex-col gap-1.5 text-[13px] font-semibold">
            <span>
              Нарада, якої це стосується <span className="font-normal text-[color:var(--muted-text)]">Необов'язково</span>
            </span>
            <select className="popup-28 w-full font-normal" value={meetingId} onChange={(e) => setMeetingId(e.target.value)}>
              <option value="">Без наради</option>
              {meetings.map((m) => (
                <option key={m.id} value={m.id}>
                  {meetingLabel(m)}
                </option>
              ))}
            </select>
            <span className="text-xs font-normal text-[color:var(--muted-text)]">Додаються журнал цієї наради і числа про неї. Назва, стенограма, документ і звук не додаються.</span>
          </label>

          <div className="flex items-center gap-2.5 rounded-xl bg-[var(--control-fill)] px-3 py-2.5 text-[13px]">
            <input id="whole-journal" type="checkbox" checked={wholeJournal} onChange={(e) => setWholeJournal(e.target.checked)} />
            <label htmlFor="whole-journal" className="min-w-0 flex-1">
              Додати весь журнал роботи, за весь час
              <span className="block text-xs text-[color:var(--muted-text)]">Без позначки: останні 30 днів. Числа у звіті завжди за весь час</span>
            </label>
            <span className="flex flex-none items-center gap-1.5 text-xs text-[color:var(--muted-text)]" aria-live="polite">
              {preparing ? (
                <>
                  <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                  Звіт готується…
                </>
              ) : prepared ? (
                `Готово · ${sizeText(total)}`
              ) : null}
            </span>
          </div>

          <div className="flex flex-col gap-1.5">
            <button type="button" className="inline-flex items-center gap-1 self-start text-[13px] font-semibold" onClick={() => setShowFiles((v) => !v)} aria-expanded={showFiles}>
              {showFiles ? <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" /> : <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />}
              Що буде у звіті
            </button>
            {showFiles && (
              <>
                <div className="settings-list">
                  {preparing && !prepared ? (
                    <div className="px-3 py-2.5 text-[13px] text-[color:var(--muted-text)]">Збирання файлів…</div>
                  ) : (
                    <>
                      {files.map((f) => {
                        const later = WRITTEN_ON_SAVE.has(f.name);
                        return (
                          <div key={f.name} className="flex items-center gap-2.5 px-3 py-2 text-[13px] border-t border-[var(--hairline)] first:border-t-0">
                            <span className="min-w-0 flex-1">
                              <span className="block break-words">{f.name}</span>
                              <span className="block text-xs text-[color:var(--muted-text)]">{f.about}</span>
                            </span>
                            <span className="flex-none text-xs tabular-nums text-[color:var(--muted-text)]">{later ? 'під час збереження' : sizeText(f.bytes)}</span>
                            {!later && prepared && (
                              <button
                                type="button"
                                className="settings-button flex-none"
                                onClick={() => void invoke('api_report_open', { code: prepared.code, name: f.name }).catch((e) => toast.error(`${e}`))}
                                disabled={preparing}
                              >
                                Переглянути
                              </button>
                            )}
                          </div>
                        );
                      })}
                      {images.length > 0 && (
                        <div className="flex items-center gap-2.5 px-3 py-2 text-[13px] border-t border-[var(--hairline)]">
                          <span className="min-w-0 flex-1">
                            <span className="block">знімки/</span>
                            <span className="block text-xs text-[color:var(--muted-text)]">Ваші знімки екрана: {images.length}</span>
                          </span>
                          <span className="flex-none text-xs tabular-nums text-[color:var(--muted-text)]">{sizeText(images.reduce((n, i) => n + i.bytes, 0))}</span>
                        </div>
                      )}
                    </>
                  )}
                </div>
                {prepared && (
                  <button
                    type="button"
                    className="self-start text-xs text-[color:var(--blue)] hover:underline"
                    onClick={() => void invoke('api_report_show_all', { code: prepared.code }).catch((e) => toast.error(`${e}`))}
                  >
                    Показати всі файли
                  </button>
                )}
                <p className="text-xs text-[color:var(--muted-text)]">
                  Імена учасників замінено на «Учасник 1, 2…», назви пристроїв приховано. Звук, тексти стенограм і документів, назви нарад та ім'я користувача Mac
                  не додаються ніколи.
                </p>
              </>
            )}
          </div>

          <button type="button" className="self-start text-xs text-[color:var(--muted-text)] hover:underline" onClick={onPublic}>
            Створити публічне звернення на GitHub (без журналу)
          </button>
        </div>
      </div>

      {/* Not under the fold: without a server this is what the form needs first */}
      {delivery && !connected && (
        <div className="mt-1 flex flex-col gap-2 rounded-xl bg-[var(--control-fill)] px-3 py-3">
          <span className="text-[13px] font-semibold">Сервер звітів не підключено</span>
          <span className="text-xs text-[color:var(--muted-text)]">Вставте код підключення від того, хто супроводжує Протокол. Підключити треба один раз.</span>
          <div className="flex gap-2">
            <input
              aria-label="Код підключення"
              className="h-7 min-w-0 flex-1 rounded-[6px] px-2 font-mono text-[13px]"
              placeholder="prk1-…"
              value={code}
              onChange={(e) => setCode(e.target.value)}
              autoComplete="off"
              spellCheck={false}
            />
            <button type="button" className="settings-button disabled:opacity-60" disabled={!code.trim() || connecting} onClick={() => void connect()}>
              {connecting ? 'Підключення…' : 'Підключити'}
            </button>
          </div>
        </div>
      )}

      <div className="flex flex-wrap items-center gap-2 pt-1">
        <span className="min-w-0 flex-1 text-xs text-[color:var(--muted-text)]">
          {connected ? (preparing ? '«Надіслати» можна натиснути одразу: звіт піде, щойно буде готовий.' : `Сервер: ${serverName(delivery)}`) : ''}
        </span>
        <button type="button" className="settings-button" onClick={onClose}>
          Скасувати
        </button>
        <button type="button" className="settings-button disabled:opacity-60" onClick={() => void save()} disabled={saving || waitingToSave}>
          {saving || waitingToSave ? 'Збереження…' : connected ? 'Зберегти файлом' : 'Зберегти звіт'}
        </button>
        {connected && (
          <button type="button" className="accent-button inline-flex items-center ctl-28" onClick={send}>
            Надіслати
          </button>
        )}
      </div>
    </>
  );
}
