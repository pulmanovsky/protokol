'use client';

import React, { useEffect, useState } from 'react';
import { invoke } from '@/lib/settingsInvoke';
import { Shield } from 'lucide-react';
import { Switch } from '@/components/ui/switch';
import { useRouter } from 'next/navigation';
import { SettingsGroup, SettingsLinkRow, SettingsRow } from '@/components/settings/SettingsGroup';
import { confirmDelete } from '@/lib/confirm';
import { plural } from '@/lib/plural';
import { toast } from '@/lib/notice';
import { formatBytes } from '@/components/settings/StorageSettings';
import { LearningReport } from '@/components/learning/LearningReport';
import { ReportServerSettings } from '@/components/settings/ReportServerSettings';
import { openSettings } from '@/lib/settingsWindow';

function Label({ title, sub }: { title: string; sub: string }) {
  return (
    <span className="flex flex-col min-w-0">
      <span>{title}</span>
      <span className="text-xs text-[color:var(--muted-text)]">{sub}</span>
    </span>
  );
}

/**
 * What stays on this Mac and how to remove it. Since 0.4.19 in two tabs:
 * `part="screen"` in «Запис» (hiding during screen sharing), `part="data"`
 * in «Дані» (the journal and deleting); the report server is in «Про програму».
 */
export function PrivacySettings({ part }: { part?: 'screen' | 'note' | 'data' } = {}) {
  const show = (p: 'screen' | 'note' | 'data') => !part || part === p;
  const router = useRouter();
  const [hide, setHide] = useState<boolean | null>(null);
  const [logSize, setLogSize] = useState<number | null>(null);
  const [voices, setVoices] = useState<number | null>(null);
  const [rules, setRules] = useState<number | null>(null);

  const load = () => {
    invoke<number>('api_log_size').then(setLogSize).catch(() => setLogSize(null));
    invoke<number>('api_voice_profile_count').then(setVoices).catch(() => setVoices(0));
    invoke<unknown[]>('api_corrections').then((c) => setRules(c.length)).catch(() => setRules(0));
  };
  useEffect(() => {
    invoke<boolean>('api_get_hide_from_screen_share').then(setHide).catch(() => setHide(false));
    load();
  }, []);

  const changeHide = async (on: boolean) => {
    setHide(on);
    try {
      await invoke('api_set_hide_from_screen_share', { enabled: on });
    } catch {
      setHide(!on);
      toast.error('Не вдалося зберегти налаштування');
    }
  };

  const clearLog = async () => {
    if (!(await confirmDelete('Очистити журнал роботи програми?', 'Технічні записи і позначки проблем буде видалено, також журнали біля кожного запису. Записи, стенограми й документи не зміняться.', 'Очистити'))) return;
    try {
      await invoke('api_log_clear');
      load();
    } catch (e) {
      toast.error(`${e}`);
    }
  };

  const deleteVoices = async () => {
    const n = voices ?? 0;
    if (!(await confirmDelete(
      `Видалити голосові відбитки ${n} ${plural(n, 'людини', 'людей', 'людей')}?`,
      'Імена залишаються, але голоси в нових записах доведеться підписати знову. Скасувати не можна.',
      'Видалити',
    ))) return;
    try {
      await invoke('api_voice_profiles_delete_all');
      load();
    } catch (e) {
      toast.error(`${e}`);
    }
  };

  const clearRules = async () => {
    const n = rules ?? 0;
    if (!(await confirmDelete(
      `Очистити пам'ять виправлень: ${n} ${plural(n, 'правило', 'правила', 'правил')}?`,
      'Нові записи більше не виправлятимуться за цими правилами. Словник не зміниться. Скасувати не можна.',
      'Очистити',
    ))) return;
    try {
      await invoke('api_corrections_clear');
      load();
    } catch (e) {
      toast.error(`${e}`);
    }
  };

  return (
    <div className="settings-stack">
      {show('note') && (
      <div className="settings-list settings-card settings-plain">
        <div className="settings-row" style={{ justifyContent: 'flex-start', gap: 12 }}>
          <span className="flex-none w-7 h-7 rounded-[7px] bg-[#0a84ff] flex items-center justify-center" aria-hidden="true">
            <Shield className="w-4 h-4 text-white" />
          </span>
          <Label
            title="Усе обробляється на цьому Mac"
            sub="Звук, стенограми, документи і голоси нікуди не надсилаються. В інтернет програма звертається лише по оновлення, моделі та календар за вашим посиланням, звіти надсилає лише на підключений вами сервер звітів, а документ у Citadel — лише після натискання кнопки «Citadel». Нарада Google Meet працює через Google, як у браузері."
          />
        </div>
      </div>
      )}

      {!part && (
      <SettingsGroup title="Google Meet">
        <SettingsLinkRow
          label="Вхід у Google, дані нарад і що бачить Протокол у вікні Meet"
          sub="Усе це в окремому розділі «Google Meet»"
          onClick={() => openSettings('section=meet')}
        />
      </SettingsGroup>
      )}

      {show('screen') && (
      <SettingsGroup title="Показ екрана">
        <SettingsRow label={<Label title="Приховувати головне вікно під час показу екрана" sub="Учасники дзвінка не бачать стенограму і список записів. Вікно Google Meet лишається видимим: його показуєте ви самі" />}>
          <Switch checked={!!hide} disabled={hide === null} onCheckedChange={(v) => void changeHide(v)} aria-label="Приховувати головне вікно під час показу екрана" />
        </SettingsRow>
        <SettingsRow label={<Label title="Панель запису" sub="Під час показу екрана її не видно іншим" />}>
          <span className="text-[13px] text-[color:var(--muted-text)] whitespace-nowrap">Прихована завжди</span>
        </SettingsRow>
      </SettingsGroup>
      )}

      {show('data') && (
      <SettingsGroup
        title="Журнал роботи програми"
        help="Журнал не надсилається сам. Його можна передати лише у звіті («Надіслати звіт…» внизу бічної панелі, у вкладці «Про програму» або в меню «Довідка»): перед збереженням чи надсиланням видно кожен файл. Щотижневий звіт іде сам, лише якщо його увімкнено там само. Старі дні стискаються і зберігаються, доки всі разом не перевищать 300 МБ; тоді видаляються найстаріші."
      >
        <SettingsRow
          label={<Label title="Журнал роботи програми" sub={`Технічні записи без текстів, назв нарад, імен учасників і назв пристроїв${logSize != null ? ` · ${formatBytes(logSize)}` : ''}. Потрібен, щоб знайти причину проблеми`} />}
        >
          <span className="flex gap-2">
            <button type="button" className="settings-button" onClick={() => void invoke('api_log_reveal').catch((e) => toast.error(`${e}`))}>
              Показати у Finder
            </button>
            <button type="button" className="settings-button" onClick={() => void clearLog()}>
              Очистити…
            </button>
          </span>
        </SettingsRow>
      </SettingsGroup>
      )}

      {!part && <ReportServerSettings />}

      {!part && <LearningReport />}

      {show('data') && (
      <SettingsGroup title="Видалення">
        <SettingsRow
          label={
            <Label
              title="Голосові відбитки"
              sub={`${voices ?? '…'} ${voices != null ? plural(voices, 'людина', 'людини', 'людей') : ''} · імена залишаються, голоси доведеться підписати знову`}
            />
          }
        >
          <button type="button" className="settings-button" style={{ color: "#e5484d" }} disabled={!voices} onClick={() => void deleteVoices()}>
            Видалити всі…
          </button>
        </SettingsRow>
        <SettingsRow
          label={
            <Label
              title="Пам'ять виправлень"
              sub={`${rules ?? '…'} ${rules != null ? plural(rules, 'правило', 'правила', 'правил') : ''} · словник не змінюється`}
            />
          }
        >
          <button type="button" className="settings-button" style={{ color: "#e5484d" }} disabled={!rules} onClick={() => void clearRules()}>
            Очистити…
          </button>
        </SettingsRow>
      </SettingsGroup>
      )}
    </div>
  );
}
