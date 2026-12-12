'use client';

import React, { useEffect, useState } from 'react';
import { invoke } from '@/lib/settingsInvoke';
import { listen } from '@tauri-apps/api/event';
import { Switch } from '@/components/ui/switch';
import { SettingsGroup, SettingsRow } from '@/components/settings/SettingsGroup';
import { confirmNative } from '@/lib/confirm';
import { toast } from '@/lib/notice';
import { serverName, type Delivery } from '@/components/ProblemReport';

function Label({ title, sub }: { title: string; sub: string }) {
  return (
    <span className="flex flex-col min-w-0">
      <span>{title}</span>
      <span className="text-xs text-[color:var(--muted-text)]">{sub}</span>
    </span>
  );
}

function when(t: string | null): string {
  if (!t) return '';
  const d = new Date(t);
  return Number.isNaN(d.getTime()) ? '' : d.toLocaleString('uk-UA', { day: '2-digit', month: '2-digit', year: 'numeric', hour: '2-digit', minute: '2-digit' });
}

/**
 * Settings → Конфіденційність → «Сервер звітів» (src-tauri/src/report_send.rs):
 * the connection code from whoever looks after Protokol, «Надіслати» in the
 * report form, and the weekly report about the work when switched on.
 */
export function ReportServerSettings() {
  const [d, setD] = useState<Delivery | null>(null);
  const [code, setCode] = useState('');
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    invoke<Delivery>('api_report_delivery').then(setD).catch(() => setD(null));
    // A report sent while Settings is open (the form, the weekly one) shows here at once
    const off = listen<Delivery>('report-delivery-changed', (e) => setD(e.payload));
    return () => {
      void off.then((stop) => stop());
    };
  }, []);

  const connect = async () => {
    setBusy(true);
    try {
      const v = await invoke<Delivery>('api_report_delivery_connect', { code });
      setD(v);
      setCode('');
      toast.success('Сервер звітів підключено', { description: serverName(v) });
    } catch (e) {
      toast.error('Сервер звітів не підключено', { description: `${e}` });
    } finally {
      setBusy(false);
    }
  };

  const check = async () => {
    setBusy(true);
    try {
      await invoke('api_report_delivery_check');
      toast.success('Зв’язок із сервером звітів є');
    } catch (e) {
      toast.error('Немає зв’язку із сервером звітів', { description: `${e}` });
    } finally {
      setBusy(false);
    }
  };

  const weekly = async (on: boolean) => {
    try {
      setD(await invoke<Delivery>('api_report_delivery_weekly', { on }));
    } catch (e) {
      toast.error(`${e}`);
    }
  };

  const disconnect = async () => {
    if (!(await confirmNative('Відключити сервер звітів?', 'Звіти більше не надсилатимуться, ключ цього Mac буде видалено. Підключити знову можна лише новим кодом.', 'Відключити'))) return;
    try {
      setD(await invoke<Delivery>('api_report_delivery_disconnect'));
    } catch (e) {
      toast.error(`${e}`);
    }
  };

  return (
    <SettingsGroup
      title="Сервер звітів"
      help="Звіт про роботу програми і звіт про проблему можна надсилати одним натисканням на сервер того, хто супроводжує Протокол. Звіт шифрується на цьому Mac ключем сервера, тож у дорозі його ніхто не прочитає. У звітах немає звуку, текстів стенограм і документів, назв нарад та імен. Без підключеного сервера програма нічого не надсилає."
    >
      {d?.connected ? (
        <>
          <SettingsRow
            label={
              <Label
                title={`Підключено: ${serverName(d)}`}
                sub={[d.last_sent ? `Останній звіт надіслано ${when(d.last_sent)}` : 'Звітів ще не надсилали', d.last_error ? `Остання помилка: ${d.last_error}` : '']
                  .filter(Boolean)
                  .join(' · ')}
              />
            }
          >
            <span className="flex gap-2">
              <button type="button" className="settings-button" disabled={busy} onClick={() => void check()}>
                Перевірити зв’язок
              </button>
              <button type="button" className="settings-button" onClick={() => void disconnect()}>
                Відключити…
              </button>
            </span>
          </SettingsRow>
          <SettingsRow
            label={
              <Label
                title="Щотижня надсилати звіт про роботу програми"
                sub={
                  d.weekly
                    ? d.last_weekly
                      ? `Останній щотижневий звіт: ${when(d.last_weekly)}. Під час запису не надсилається`
                      : 'Перший надійде протягом години. Під час запису не надсилається'
                    : 'Лише числа і журнал роботи, без ваших описів. Під час запису не надсилається'
                }
              />
            }
          >
            <Switch checked={d.weekly} onCheckedChange={(v) => void weekly(v)} aria-label="Щотижня надсилати звіт про роботу програми" />
          </SettingsRow>
          <SettingsRow label={<Label title="Надіслані звіти" sub="Копії останніх надісланих звітів на цьому Mac: видно, що саме пішло" />}>
            <button type="button" className="settings-button" onClick={() => void invoke('api_report_sent_folder').catch((e) => toast.error(`${e}`))}>
              Показати у Finder
            </button>
          </SettingsRow>
        </>
      ) : (
        <SettingsRow label={<Label title="Код підключення" sub="Його дає той, хто супроводжує Протокол. Вставте код повністю і натисніть «Підключити»" />}>
          <span className="flex gap-2">
            <input
              type="text"
              className="w-[220px] font-mono"
              value={code}
              placeholder="prk1-…"
              spellCheck={false}
              autoComplete="off"
              onChange={(e) => setCode(e.target.value)}
              aria-label="Код підключення"
            />
            <button type="button" className="settings-button disabled:opacity-60" disabled={busy || code.trim().length < 20} onClick={() => void connect()}>
              {busy ? 'Перевірка…' : 'Підключити'}
            </button>
          </span>
        </SettingsRow>
      )}
    </SettingsGroup>
  );
}
