'use client';

import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog';
import { useRecordingState } from '@/contexts/RecordingStateContext';
import { copiesToOffer, keepCopies, setInstallGuideBusy, type InstallState, type OtherCopy } from '@/lib/install';
import { toast } from '@/lib/notice';

/** A little after launch, so the window is drawn first */
const FIRST_LOOK_MS = 800;
const DOWNLOAD_URL = 'https://github.com/pulmanovsky/protokol/releases/latest';
const SOUND_NOTICE_ID = 'sound-not-kept';

type Kind = 'missing' | 'move' | 'copies';

function kindOf(state: InstallState): Kind | null {
  if (state.missing.length > 0) return 'missing';
  if (state.outside_applications) return 'move';
  if (copiesToOffer(state).length > 0) return 'copies';
  return null;
}

function copyWord(n: number): string {
  const mod10 = n % 10;
  const mod100 = n % 100;
  if (mod10 === 1 && mod100 !== 11) return 'копія';
  if (mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14)) return 'копії';
  return 'копій';
}

const version = (c: OtherCopy) => (c.version ? `версія ${c.version}` : 'версія невідома');

/**
 * In the main window, once per launch: this copy of the app lacks a part
 * (the sound of recordings would not be kept), runs outside «Програми» (it
 * can move itself there) or has other copies beside it (they can go to the
 * Trash). Also says at once when a recording's sound stops being kept.
 */
export function InstallGuide() {
  const { isRecording } = useRecordingState();
  const [state, setState] = useState<InstallState | null>(null);
  const [kind, setKind] = useState<Kind | null>(null);
  const [working, setWorking] = useState(false);
  const [copies, setCopies] = useState<OtherCopy[]>([]);
  const looked = useRef(false);

  const close = () => {
    if (kind === 'copies' && copies.length > 0) keepCopies(copies.map((c) => c.path));
    setKind(null);
    setInstallGuideBusy(false);
  };

  // Once per launch, by itself; never over a recording
  useEffect(() => {
    if (looked.current || isRecording) {
      if (!looked.current) setInstallGuideBusy(false);
      return;
    }
    const first = setTimeout(() => {
      looked.current = true;
      invoke<InstallState>('api_install_state')
        .then((now) => {
          setState(now);
          setCopies(copiesToOffer(now));
          const k = kindOf(now);
          setKind(k);
          if (!k) setInstallGuideBusy(false);
        })
        .catch(() => setInstallGuideBusy(false));
    }, FIRST_LOOK_MS);
    return () => clearTimeout(first);
  }, [isRecording]);

  // The recording's sound is not being kept: said once per recording, at once
  useEffect(() => {
    let said = false;
    const subscriptions = [
      listen('recording-started', () => {
        said = false;
        toast.dismiss(SOUND_NOTICE_ID);
      }),
      listen<{ sound_kept?: boolean }>('live-audio-levels', (e) => {
        if (e.payload.sound_kept !== false || said) return;
        said = true;
        invoke<InstallState>('api_install_state')
          .then((now) => {
            const broken = now.missing.length > 0;
            toast.error('Звук запису не зберігається', {
              id: SOUND_NOTICE_ID,
              description: broken
                ? 'У цій копії Протоколу бракує складника для збереження звуку. Стенограма записується далі.'
                : 'Стенограма записується далі. Перевірте, чи є вільне місце на диску. Причину записано в журналі.',
              duration: Infinity,
              action: broken
                ? {
                    label: 'Що робити',
                    onClick: () => {
                      setState(now);
                      setKind('missing');
                    },
                  }
                : undefined,
            });
          })
          .catch(() => {});
      }),
    ];
    return () => {
      subscriptions.forEach((p) => p.then((f) => f()));
    };
  }, []);

  const move = async () => {
    setWorking(true);
    try {
      // The app quits here and opens again from «Програми»
      await invoke('api_move_to_applications');
    } catch (e) {
      toast.error('Не вдалося перемістити Протокол', {
        description: typeof e === 'string' ? e : 'Перетягніть Протокол у папку «Програми» у Finder і відкрийте його звідти.',
        duration: 12000,
      });
      setWorking(false);
    }
  };

  const trash = async (copy: OtherCopy) => {
    setWorking(true);
    try {
      await invoke('api_trash_other_copy', { path: copy.path });
      const left = copies.filter((c) => c.path !== copy.path);
      setCopies(left);
      toast.success('Копію переміщено в Кошик', { description: copy.shown });
      if (left.length === 0) {
        setKind(null);
        setInstallGuideBusy(false);
      }
    } catch (e) {
      toast.error('Не вдалося перемістити копію в Кошик', {
        description: typeof e === 'string' ? e : 'Перемістіть її в Кошик у Finder.',
      });
    } finally {
      setWorking(false);
    }
  };

  if (!state || !kind) return null;

  return (
    <Dialog open onOpenChange={(open) => !open && !working && close()}>
      <DialogContent className="max-w-[520px] gap-3.5 rounded-[24px] p-6 pb-5">
        {kind === 'missing' && (
          <>
            <DialogTitle className="pr-6 text-[17px] font-bold leading-snug text-gray-900">Протокол установлено не повністю</DialogTitle>
            <DialogDescription className="text-[13.5px] leading-[1.5] text-gray-700">
              У цій копії програми бракує складників. Не працюватиме: {state.missing.join(', ')}. Стенограми записуватимуться, але без цих складників
              робота буде неповною.
            </DialogDescription>
            <p className="text-[13px] leading-[1.5] text-gray-700">
              Завантажте Протокол заново, перетягніть його в папку «Програми» і відкрийте звідти. Записи та налаштування збережуться.
            </p>
            <div className="mt-0.5 flex justify-end gap-2">
              <button type="button" className="sheet-btn" onClick={close}>
                Закрити
              </button>
              <button
                type="button"
                className="sheet-btn sheet-btn-blue"
                onClick={() => void invoke('open_external_url', { url: DOWNLOAD_URL }).catch(() => {})}
              >
                Завантажити Протокол
              </button>
            </div>
          </>
        )}

        {kind === 'move' && (
          <>
            <DialogTitle className="pr-6 text-[17px] font-bold leading-snug text-gray-900">Перемістити Протокол у «Програми»?</DialogTitle>
            {state.translocated ? (
              <DialogDescription className="text-[13.5px] leading-[1.5] text-gray-700">
                Протокол відкрито просто з папки завантажень, тому macOS запускає його з прихованої копії, і програма не може переміститися сама.
                Закрийте Протокол, перетягніть його у Finder у папку «Програми» і відкрийте звідти.
              </DialogDescription>
            ) : (
              <DialogDescription className="text-[13.5px] leading-[1.5] text-gray-700">
                Протокол запущено з папки {state.folder || 'поза «Програмами»'}. У папці «Програми» оновлення встановлюються правильно, а macOS не плутає
                програму з іншими копіями. Протокол закриється і відкриється знову вже звідти.
              </DialogDescription>
            )}
            {!state.translocated && state.replaces && (
              <p className="text-[13px] leading-[1.5] text-gray-700">
                У «Програмах» уже є Протокол ({version(state.replaces)}). Його буде переміщено в Кошик.
              </p>
            )}
            <div className="mt-0.5 flex justify-end gap-2">
              <button type="button" className="sheet-btn" onClick={close} disabled={working}>
                {state.translocated ? 'Зрозуміло' : 'Не зараз'}
              </button>
              {!state.translocated && (
                <button type="button" className="sheet-btn sheet-btn-blue" onClick={() => void move()} disabled={working || isRecording}>
                  {working ? 'Переміщення…' : 'Перемістити'}
                </button>
              )}
            </div>
          </>
        )}

        {kind === 'copies' && (
          <>
            <DialogTitle className="pr-6 text-[17px] font-bold leading-snug text-gray-900">
              {copies.length === 1 ? 'На цьому Mac є ще одна копія Протоколу' : `На цьому Mac є ще ${copies.length} ${copyWord(copies.length)} Протоколу`}
            </DialogTitle>
            <DialogDescription className="text-[13.5px] leading-[1.5] text-gray-700">
              Інша копія може відкритися замість цієї і працювати зі старою версією. Зараз відкрито версію {state.version} з папки «Програми».
            </DialogDescription>
            <div className="flex flex-col gap-2">
              {copies.map((c) => (
                <div key={c.path} className="flex items-center gap-3 rounded-2xl border border-[color:var(--card-border)] bg-[var(--card-bg)] px-4 py-3">
                  <div className="min-w-0 flex-1">
                    <div className="truncate text-[14px] font-semibold text-gray-900" title={c.shown}>
                      {c.shown}
                    </div>
                    <div className="text-[12.5px] text-[color:var(--muted-text)]">{version(c)}</div>
                  </div>
                  <button type="button" className="sheet-btn" onClick={() => void trash(c)} disabled={working}>
                    У Кошик
                  </button>
                </div>
              ))}
            </div>
            <div className="mt-0.5 flex justify-end">
              <button type="button" className="sheet-btn" onClick={close} disabled={working}>
                Залишити
              </button>
            </div>
          </>
        )}
      </DialogContent>
    </Dialog>
  );
}
