'use client';

import React, { useEffect, useState } from 'react';
import { invoke } from '@/lib/settingsInvoke';
import { SettingsGroup, SettingsRow } from '@/components/settings/SettingsGroup';
import { confirmNative } from '@/lib/confirm';
import { toast } from '@/lib/notice';
import type { CitadelStatus } from '@/components/MeetingDetails/CitadelSendSheet';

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
 * Settings → Дані → «Citadel» (src-tauri/src/citadel.rs): the
 * address, the key id and the secret issued in Citadel. The secret goes to
 * the Keychain at once and is never shown again.
 */
export function CitadelSettings() {
  const [s, setS] = useState<CitadelStatus | null>(null);
  const [url, setUrl] = useState('');
  const [keyId, setKeyId] = useState('');
  const [secret, setSecret] = useState('');
  const [busy, setBusy] = useState(false);
  const [me, setMe] = useState('');

  useEffect(() => {
    invoke<CitadelStatus>('api_citadel_status')
      .then((v) => {
        setS(v);
        setMe(v.me ?? '');
      })
      .catch(() => setS(null));
  }, []);

  const saveMe = async () => {
    if ((s?.me ?? '') === me.trim()) return;
    try {
      setS(await invoke<CitadelStatus>('api_citadel_set_me', { me }));
    } catch (e) {
      toast.error(`${e}`);
    }
  };

  const connect = async () => {
    setBusy(true);
    try {
      const v = await invoke<CitadelStatus>('api_citadel_connect', { url, keyId, secret });
      setS(v);
      setSecret('');
      toast.success('Citadel підключено', { description: v.server ?? undefined });
    } catch (e) {
      toast.error('Citadel не підключено', { description: `${e}` });
    } finally {
      setBusy(false);
    }
  };

  const check = async () => {
    setBusy(true);
    try {
      setS(await invoke<CitadelStatus>('api_citadel_check'));
      toast.success('Зв’язок із Citadel є');
    } catch (e) {
      toast.error('Немає зв’язку з Citadel', { description: `${e}` });
    } finally {
      setBusy(false);
    }
  };

  const disconnect = async () => {
    if (!(await confirmNative('Відключити Citadel?', 'Секрет буде видалено з Keychain. Наради, що чекають на зв’язок, не будуть надіслані. Підключити знову можна з новим або тим самим ключем.', 'Відключити'))) return;
    try {
      setS(await invoke<CitadelStatus>('api_citadel_disconnect'));
    } catch (e) {
      toast.error(`${e}`);
    }
  };

  const field = 'w-[240px] font-mono';

  return (
    <SettingsGroup
      title="Citadel"
      help="Документ наради можна надіслати в Citadel кнопкою «Citadel» на сторінці документа: кожна людина отримає свій блок документа під своїм ім’ям; імена з Google Meet і email не надсилаються. Надсилається лише після натискання «Citadel» на затвердженому документі, захищеним з’єднанням https (у локальній мережі можна http для перевірки), кожен запит підписано ключем. Секрет зберігається лише у Keychain цього Mac."
    >
      {s?.connected ? (
        <>
        <SettingsRow
          label={
            <Label
              title={`Підключено: ${s.server ?? ''}`}
              sub={[
                s.unencrypted ? 'Без шифрування (http): лише для перевірки в локальній мережі' : '',
                s.expires_at ? `Ключ діє до ${when(s.expires_at)}` : '',
                s.checked_at ? `Перевірено ${when(s.checked_at)}` : '',
                s.waiting > 0 ? `Чекають на зв’язок: ${s.waiting} ${s.waiting === 1 ? 'нарада' : s.waiting < 5 ? 'наради' : 'нарад'}` : '',
              ]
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
        <SettingsRow label={<Label title="Ваше ім’я в Citadel" sub="Під ним у Citadel піде ваш блок документа («Я»)" />}>
          <input
            type="text"
            className="w-[240px]"
            value={me}
            spellCheck={false}
            autoComplete="off"
            onChange={(e) => setMe(e.target.value)}
            onBlur={() => void saveMe()}
            onKeyDown={(e) => e.key === 'Enter' && void saveMe()}
            aria-label="Ваше ім’я в Citadel"
          />
        </SettingsRow>
        </>
      ) : (
        <>
          <SettingsRow label={<Label title="Адреса" sub="Адреса Citadel з інструкції до ключа. Без шифрування (http) приймається лише адреса в локальній мережі" />}>
            <input type="text" className={field} value={url} placeholder="https://…" spellCheck={false} autoComplete="off" onChange={(e) => setUrl(e.target.value)} aria-label="Адреса Citadel" />
          </SettingsRow>
          <SettingsRow label={<Label title="Ідентифікатор ключа" sub="Видається в Citadel разом із секретом" />}>
            <input type="text" className={field} value={keyId} spellCheck={false} autoComplete="off" onChange={(e) => setKeyId(e.target.value)} aria-label="Ідентифікатор ключа" />
          </SettingsRow>
          <SettingsRow label={<Label title="Секрет" sub="Після підключення зберігається лише у Keychain і більше не показується" />}>
            <span className="flex gap-2">
              <input type="password" className={field} value={secret} spellCheck={false} autoComplete="off" onChange={(e) => setSecret(e.target.value)} aria-label="Секрет" />
              <button
                type="button"
                className="settings-button disabled:opacity-60"
                disabled={busy || !url.trim() || !keyId.trim() || secret.trim().length < 16}
                onClick={() => void connect()}
              >
                {busy ? 'Перевірка…' : 'Підключити'}
              </button>
            </span>
          </SettingsRow>
        </>
      )}
    </SettingsGroup>
  );
}
