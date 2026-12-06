'use client';

import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { answerPrompt } from '@/components/MeetPrompt';
import { participantsText, useMeetLive, type MeetPrompt } from '@/lib/meet';

/**
 * The Google Meet offer under the capsule of the Meet window's toolbar
 * (meet/mod.rs, shown while that window is in front). Nothing starts or
 * stops unless a button is pressed; the offer goes away by itself once the
 * recording starts or ends.
 */
export default function MeetPop() {
  const [prompt, setPrompt] = useState<MeetPrompt | null>(null);
  const live = useMeetLive();

  useEffect(() => {
    document.documentElement.style.background = 'transparent';
    document.body.style.background = 'transparent';
    invoke<MeetPrompt | null>('meet_prompt_current')
      .then((p) => setPrompt(p ?? null))
      .catch(() => {});
    const un = listen<MeetPrompt | null>('meet-prompt', (e) => setPrompt(e.payload ?? null));
    return () => {
      un.then((f) => f());
    };
  }, []);

  // A call in a browser is offered in the main window or the island, not here
  if (!prompt || prompt.kind === 'browser') return null;
  // After «Відкрити в Протоколі» for a call that was open in a browser
  if (prompt.kind === 'hint') {
    const browser = prompt.service || 'браузері';
    return (
      <div className="mpop" role="alertdialog" aria-label={`Закрийте нараду в ${browser}`}>
        <p className="mpop-title">Закрийте нараду в {browser}</p>
        <p className="mpop-sub">Інакше ви будете в ній двічі, і звук повторюватиметься.</p>
        <div className="mpop-btns">
          <button type="button" className="mpop-btn" onClick={() => answerPrompt('no')}>
            Зрозуміло
          </button>
        </div>
      </div>
    );
  }
  const start = prompt.kind === 'start';
  // The card holds two lines under its title: a long meeting name is cut
  // so that the count of participants and the last sentence stay
  const details = start
    ? [live.title ? shorten(live.title, 60) : null, live.inCall ? participantsText(live.participants) : null].filter(Boolean).join(' · ')
    : prompt.title
      ? `Завершити запис «${shorten(prompt.title, 32)}»? Обробка почнеться одразу.`
      : 'Завершити запис? Обробка почнеться одразу.';

  return (
    <div className={`mpop ${start ? '' : 'mpop-stop'}`} role="alertdialog" aria-label={start ? 'Нарада почалась, а запис не йде' : 'Нарада в Meet завершилась'}>
      <p className="mpop-title">{start ? 'Нарада почалась, а запис не йде' : 'Нарада в Meet завершилась'}</p>
      {details && <p className="mpop-sub">{details}</p>}
      <div className="mpop-btns">
        <button type="button" className="mpop-btn" onClick={() => answerPrompt('no')}>
          {start ? 'Не цього разу' : 'Продовжити запис'}
        </button>
        <button type="button" className="mpop-btn mpop-red" onClick={() => answerPrompt(start ? 'start' : 'stop')}>
          {start && <i aria-hidden="true" />}
          {start ? 'Почати запис' : 'Завершити запис'}
        </button>
      </div>
    </div>
  );
}

function shorten(text: string, max: number): string {
  const t = text.trim();
  return t.length <= max ? t : `${t.slice(0, max - 1).trimEnd()}…`;
}
