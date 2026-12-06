'use client';

import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { CheckCircle2, Mic, Volume2, XCircle } from 'lucide-react';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog';
import { useRecordingState } from '@/contexts/RecordingStateContext';
import { useAudioSources } from '@/lib/audioSources';
import { lacks, onOpenAccessGuide, openAccessGuide, SETTINGS_NAMES, useAccess, type Access, type AccessState } from '@/lib/access';
import { toast } from '@/lib/notice';
import { useInstallGuideBusy } from '@/lib/install';

/** A little after launch, so the window is drawn first */
const FIRST_LOOK_MS = 1500;
const NOTICE_ID = 'access-system-sound';

function openSettings(pane: 'Privacy_ScreenCapture' | 'Privacy_Microphone') {
  invoke('open_system_settings', { preferencePane: pane }).catch(() => {
    toast.error('Не вдалося відкрити Системні параметри', {
      description: `Відкрийте їх самостійно: ${SETTINGS_NAMES.settings} → ${SETTINGS_NAMES.privacy}.`,
      duration: 12000,
    });
  });
}

function Mark({ access }: { access: Access }) {
  if (access === 'granted') {
    return (
      <span className="flex items-center gap-1 text-[13px] font-semibold text-gray-900">
        <CheckCircle2 className="h-4 w-4 text-[#1f9d55]" aria-hidden="true" />
        Дозволено
      </span>
    );
  }
  if (access === 'unknown') {
    return <span className="text-[13px] text-[color:var(--muted-text)]">macOS не повідомляє</span>;
  }
  return (
    <span className="flex items-center gap-1 text-[13px] font-semibold text-[#B3261E] dark:text-[#FF8A80]">
      <XCircle className="h-4 w-4" aria-hidden="true" />
      Немає доступу
    </span>
  );
}

function Row({ icon, title, what, access, children }: { icon: React.ReactNode; title: string; what: string; access: Access; children?: React.ReactNode }) {
  return (
    <div className="flex items-center gap-3 rounded-2xl border border-[color:var(--card-border)] bg-[var(--card-bg)] px-4 py-3">
      <div className="flex size-9 flex-none items-center justify-center rounded-full bg-[var(--selected)] text-gray-900">{icon}</div>
      <div className="min-w-0 flex-1">
        <div className="text-[14px] font-semibold text-gray-900">{title}</div>
        <div className="text-[12.5px] leading-[1.35] text-[color:var(--muted-text)]">{what}</div>
      </div>
      <div className="flex flex-none items-center gap-2.5">
        <Mark access={access} />
        {children}
      </div>
    </div>
  );
}

/**
 * In the main window: says at launch (so also right after an update, when
 * macOS takes the access back) that the microphone or the computer's sound
 * is not allowed, leads to the right place in System Settings and tells what
 * to press there. The marks change by themselves once the access is given.
 * A recording that starts without the computer's sound gets a notice.
 */
export function AccessGuide() {
  const [access, look] = useAccess();
  const [sources] = useAudioSources();
  const { isRecording } = useRecordingState();
  const [open, setOpen] = useState(false);
  const [asking, setAsking] = useState(false);
  const offered = useRef(false);
  const wasMissing = useRef(false);
  // The window about this copy of the app comes first
  const installBusy = useInstallGuideBusy();

  const micMissing = sources.micEnabled && lacks(access?.microphone);
  const soundMissing = sources.systemEnabled && lacks(access?.system_sound);
  const missing = micMissing || soundMissing;

  // Once per launch, by itself; never over a recording
  useEffect(() => {
    if (!access || offered.current || isRecording || !missing || installBusy) return;
    const first = setTimeout(() => {
      offered.current = true;
      setOpen(true);
    }, FIRST_LOOK_MS);
    return () => clearTimeout(first);
  }, [access, isRecording, missing, installBusy]);

  // «Надати доступ» anywhere in the app, also from the corner panel
  useEffect(() => {
    const show = () => {
      void look(true);
      setOpen(true);
    };
    const off = onOpenAccessGuide(show);
    const un = listen('open-access-guide', show);
    return () => {
      off();
      un.then((f) => f());
    };
  }, [look]);

  // Given while the window is open: said once, and the window goes
  useEffect(() => {
    if (missing) {
      wasMissing.current = true;
      return;
    }
    if (!wasMissing.current) return;
    wasMissing.current = false;
    toast.dismiss(NOTICE_ID);
    if (open) {
      setOpen(false);
      toast.success('Доступ надано', { description: 'Протокол записуватиме і мікрофон, і звук комп\'ютера.' });
    }
  }, [missing, open]);

  // A recording that starts without the computer's sound
  const sourcesRef = useRef(sources);
  sourcesRef.current = sources;
  const warn = useCallback((now: AccessState | null) => {
    if (!now || !sourcesRef.current.systemEnabled || !lacks(now.system_sound)) return;
    toast.error('Звук комп’ютера не записується', {
      id: NOTICE_ID,
      description: 'Протокол не має доступу до звуку комп\'ютера: голосів учасників у записі не буде.',
      duration: Infinity,
      action: { label: 'Надати доступ', onClick: () => openAccessGuide() },
    });
  }, []);
  useEffect(() => {
    const un = listen('recording-started', () => {
      void look().then(warn);
    });
    return () => {
      un.then((f) => f());
    };
  }, [look, warn]);

  const askMicrophone = async () => {
    if (access?.microphone === 'denied') {
      openSettings('Privacy_Microphone');
      return;
    }
    setAsking(true);
    try {
      await invoke<boolean>('trigger_microphone_permission');
    } catch (e) {
      console.error('Microphone question failed', e);
    } finally {
      setAsking(false);
      void look();
    }
  };

  // macOS puts its question only the first time; after a denial only System Settings help
  const askSound = async () => {
    setAsking(true);
    try {
      await invoke<AccessState>('request_system_sound_access');
    } catch (e) {
      console.error('System sound question failed', e);
    } finally {
      setAsking(false);
      void look();
    }
  };

  if (!access) return null;

  // macOS still asks: one press here and one in its question. After a denial
  // it does not ask again, and the way goes through System Settings.
  const willAsk = (micMissing && access.microphone === 'not_asked') || (soundMissing && access.system_sound === 'not_asked');
  const soundDenied = soundMissing && access.system_sound === 'denied';

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogContent className="max-w-[560px] gap-3.5 rounded-[24px] p-6 pb-5">
        <DialogTitle className="pr-6 text-[17px] font-bold leading-snug text-gray-900">Протоколу потрібен доступ до звуку</DialogTitle>
        <DialogDescription className="text-[13.5px] leading-[1.5] text-gray-700">
          Без цього доступу запис буде неповним. Після оновлення Протоколу macOS може вимагати надати доступ знову.
        </DialogDescription>

        <div className="flex flex-col gap-2">
          {sources.micEnabled && (
            <Row icon={<Mic className="h-[18px] w-[18px]" />} title="Мікрофон" what="Ваш голос" access={access.microphone}>
              {lacks(access.microphone) && (
                <button type="button" className="sheet-btn" disabled={asking} onClick={askMicrophone}>
                  {access.microphone === 'denied' ? 'Відкрити параметри' : 'Дозволити'}
                </button>
              )}
            </Row>
          )}
          {sources.systemEnabled && (
            <Row icon={<Volume2 className="h-[18px] w-[18px]" />} title="Звук комп'ютера" what="Голоси учасників дзвінка" access={access.system_sound}>
              {access.system_sound === 'not_asked' && (
                <button type="button" className="sheet-btn" disabled={asking} onClick={askSound}>
                  Дозволити
                </button>
              )}
            </Row>
          )}
        </div>

        {willAsk && (
          <p className="text-[13px] leading-[1.5] text-gray-700">
            Натисніть «Дозволити» в рядку вище. macOS покаже запитання: виберіть у ньому «Дозволити» (Allow).
          </p>
        )}

        {micMissing && access.microphone === 'denied' && (
          <p className="text-[13px] leading-[1.5] text-gray-700">
            Мікрофон: натисніть «Відкрити параметри» в рядку вище. У розділі «{SETTINGS_NAMES.microphone}» ({SETTINGS_NAMES.settings} →{' '}
            {SETTINGS_NAMES.privacy}) увімкніть Протокол і поверніться сюди.
          </p>
        )}

        {soundDenied && (
          <section aria-label="Як надати доступ до звуку комп'ютера" className="flex flex-col gap-2.5 rounded-2xl bg-[var(--system-fill)] px-4 py-3.5">
            <h3 className="text-[13.5px] font-bold text-gray-900">Як надати доступ до звуку комп&apos;ютера</h3>
            <ol className="flex list-decimal flex-col gap-1.5 pl-5 text-[13px] leading-[1.45] text-gray-700">
              <li>
                Натисніть «Відкрити параметри». Відкриється розділ «{SETTINGS_NAMES.screenAndSound}».
              </li>
              <li>
                Унизу розділу знайдіть список «{SETTINGS_NAMES.soundOnly}» і ввімкніть у ньому Протокол. Якщо перемикач уже ввімкнено, вимкніть і ввімкніть
                його знову.
              </li>
              <li>Якщо Протокол є й у верхньому списку, увімкніть його і там.</li>
              <li>Якщо Протоколу в списку немає, натисніть «+» під списком і виберіть Протокол у папці «Програми».</li>
              <li>
                Поверніться до Протоколу: позначка «Дозволено» з&apos;явиться тут сама. Якщо вона не з&apos;явилася, закрийте Протокол і відкрийте його
                знову.
              </li>
            </ol>
            <div>
              <button type="button" className="sheet-btn sheet-btn-blue" onClick={() => openSettings('Privacy_ScreenCapture')}>
                Відкрити параметри
              </button>
            </div>
          </section>
        )}

        <div className="mt-0.5 flex justify-end">
          <button type="button" className="sheet-btn" onClick={() => setOpen(false)}>
            {missing ? 'Пізніше' : 'Готово'}
          </button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
