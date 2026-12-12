'use client';

import { FormEvent, useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { toast } from '@/lib/notice';
import { ASK_EVENT, PASTE_EVENT, openInProtokol, setSheetsMounted, type AskDetail } from '@/lib/browserCall';

/**
 * A browser on the microphone, most likely a Google Meet call (lib/browserCall):
 * - «Почати запис» asks first: open the call in Protokol's window, record
 *   anyway, or not start;
 * - when the meeting's link could not be read from the browser, it is asked
 *   for here, and the call then opens in Protokol's window.
 */
export function BrowserCallSheets() {
  const [ask, setAsk] = useState<AskDetail | null>(null);
  // The browser whose call's link is asked for
  const [paste, setPaste] = useState<string | null>(null);
  const [text, setText] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    setSheetsMounted(true);
    const showPaste = (browser: string | null | undefined) => {
      setText('');
      setError(null);
      setPaste(browser || 'браузері');
    };
    const onAsk = (e: Event) => setAsk((e as CustomEvent<AskDetail>).detail);
    const onPaste = (e: Event) => showPaste((e as CustomEvent<{ browser?: string }>).detail?.browser);
    window.addEventListener(ASK_EVENT, onAsk);
    window.addEventListener(PASTE_EVENT, onPaste);
    const un = listen<{ browser?: string }>('browser-call-paste', (e) => showPaste(e.payload?.browser));
    return () => {
      setSheetsMounted(false);
      window.removeEventListener(ASK_EVENT, onAsk);
      window.removeEventListener(PASTE_EVENT, onPaste);
      un.then((f) => f());
    };
  }, []);

  const answer = (choice: 'open' | 'record' | 'cancel') => {
    if (!ask) return;
    const { call, resolve } = ask;
    setAsk(null);
    resolve(choice === 'record');
    if (choice === 'open') {
      openInProtokol(call.browser, call.link).catch((e) => toast.error(typeof e === 'string' ? e : 'Не вдалося відкрити нараду'));
    }
  };

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!text.trim() || busy) return;
    setBusy(true);
    setError(null);
    try {
      await openInProtokol(paste, text);
      setPaste(null);
    } catch (err) {
      setError(typeof err === 'string' ? err : 'Не вдалося відкрити нараду');
    } finally {
      setBusy(false);
    }
  };

  const browser = ask?.call.browser ?? '';
  // Without the meeting's link it is only known that the browser uses the microphone
  const known = !!ask?.call.link;

  return (
    <>
      <Dialog open={!!ask} onOpenChange={(open) => !open && answer('cancel')}>
        <DialogContent className="max-w-[440px] gap-3 rounded-[24px] p-[18px] pb-4">
          <DialogHeader className="text-left space-y-1 pr-6">
            <DialogTitle className="text-[16px] font-bold text-gray-900">
              {known ? `Нарада Google Meet відкрита в ${browser}` : `${browser} використовує мікрофон`}
            </DialogTitle>
            <DialogDescription className="text-[13.5px] leading-[1.45] text-gray-700">
              {known ? '' : 'Якщо це нарада Google Meet, відкрийте її у вікні Протоколу. '}
              У вікні Протоколу запис має імена учасників і голос кожного окремо. Запис із браузера їх не має: спікерів буде
              розпізнано лише за голосом, і частину реплік доведеться виправляти.
            </DialogDescription>
          </DialogHeader>
          <p className="text-[12.5px] leading-[1.45] text-[color:var(--muted-text)]">
            Після переходу закрийте нараду в {browser}, щоб не бути в ній двічі.
          </p>
          <div className="flex justify-end gap-2 flex-wrap">
            <button type="button" onClick={() => answer('cancel')} className="sheet-btn">
              Скасувати
            </button>
            <button type="button" onClick={() => answer('record')} className="sheet-btn">
              {known ? `Записати з ${browser}` : 'Записати'}
            </button>
            <button type="button" onClick={() => answer('open')} className="sheet-btn sheet-btn-blue">
              Відкрити в Протоколі
            </button>
          </div>
        </DialogContent>
      </Dialog>

      <Dialog open={paste !== null} onOpenChange={(open) => !open && setPaste(null)}>
        <DialogContent className="max-w-[420px] gap-3 rounded-[24px] p-[18px] pb-4">
          <DialogHeader className="text-left space-y-1 pr-6">
            <DialogTitle className="text-[16px] font-bold text-gray-900">Вставте посилання на нараду</DialogTitle>
            <DialogDescription className="text-[13.5px] leading-[1.45] text-gray-700">
              У {paste} клацніть адресний рядок наради, скопіюйте адресу (⌘C) і вставте її сюди (⌘V).
            </DialogDescription>
          </DialogHeader>
          <form onSubmit={submit} className="flex flex-col gap-2">
            <label htmlFor="browser-call-link" className="text-[12px] font-semibold text-[color:var(--muted-text)]">
              Посилання Google Meet або код наради
            </label>
            <input
              id="browser-call-link"
              autoFocus
              value={text}
              onChange={(e) => setText(e.target.value)}
              placeholder="meet.google.com/abc-defg-hij"
              className="h-7 rounded-[6px] bg-[var(--card-bg)] px-2 text-[13px] outline-none placeholder:text-[color:var(--muted-text)]"
            />
            {error && <p className="text-[12.5px] text-red-600 dark:text-red-400">{error}</p>}
            <div className="flex justify-end gap-2 mt-1">
              <button type="button" onClick={() => setPaste(null)} className="sheet-btn">
                Скасувати
              </button>
              <button type="submit" disabled={!text.trim() || busy} className="sheet-btn sheet-btn-blue disabled:opacity-50">
                Відкрити в Протоколі
              </button>
            </div>
          </form>
        </DialogContent>
      </Dialog>
    </>
  );
}
