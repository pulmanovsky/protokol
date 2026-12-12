"use client";

import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Check, Clock } from 'lucide-react';
import type { DocumentProgress as Progress, PlanStep } from '@/lib/recordState';

/** Asks the record's page to show the transcript (page-content listens) */
export const SHOW_TRANSCRIPT_EVENT = 'protokol:show-transcript';

/** The generator's step in words: «Report summary 3/23» → «Підсумовування виступів: 3 з 23» */
function describe(stage: string): string {
  const m = stage.match(/^(.*?)\s*(\d+)\/(\d+)$/);
  const [name, n, total] = m ? [m[1], m[2], m[3]] : [stage, '', ''];
  const of = n ? `: ${n} з ${total}` : '';
  if (name.startsWith('Overall summary')) return 'Загальний підсумок';
  if (name.startsWith('Report summary')) return `Підсумовування виступів${of}`;
  if (name.startsWith('Reports')) return `Поділ на доповіді${of}`;
  if (name.startsWith('Decisions and tasks')) return 'Пошук рішень і завдань';
  if (name.startsWith('Decisions')) return 'Пошук рішень';
  if (name.startsWith('Tasks')) return 'Пошук завдань';
  if (name.startsWith('Speaker names')) return 'Підписування спікерів';
  if (name.startsWith('Control')) return `Перевірка завдань попередньої наради${of}`;
  return 'Підготовка документа';
}

function stepLabel(step: PlanStep): string {
  switch (step.kind) {
    case 'speaker':
      return step.name ?? 'Доповідач';
    case 'items':
      return 'Рішення та завдання';
    case 'overall':
      return 'Загальний підсумок';
    default:
      return 'Контроль завдань попередньої наради';
  }
}

function StepRow({ step, current }: { step: PlanStep; current: boolean }) {
  return (
    <li
      aria-current={current ? 'step' : undefined}
      className={`flex items-center gap-2.5 h-[30px] px-2.5 rounded-lg text-sm ${current ? 'bg-[var(--selected)] font-semibold text-gray-900' : step.done ? 'text-gray-900' : 'text-[color:var(--muted-text)]'}`}
    >
      <span className="w-4 flex justify-center flex-none" aria-hidden="true">
        {step.done ? (
          <Check className="w-4 h-4 text-[color:var(--green-text)]" strokeWidth={2.6} />
        ) : current ? (
          <span className="w-3.5 h-3.5 rounded-full border-2 border-[var(--blue)] border-t-transparent animate-spin" />
        ) : (
          <span className="w-1.5 h-1.5 rounded-full bg-[color:var(--muted-text)] opacity-60" />
        )}
      </span>
      <span className="flex-1 min-w-0 truncate">{stepLabel(step)}</span>
    </li>
  );
}

/** Progress of the document being written: «Крок 4 з 9 · ще ≈ 8 хв» and its steps */
export function DocumentProgress({ meetingId }: { meetingId?: string }) {
  const [progress, setProgress] = useState<Progress | null>(null);
  useEffect(() => {
    const tick = () => invoke<Progress | null>('api_document_progress').then(setProgress).catch(() => {});
    tick();
    const id = window.setInterval(tick, 1500);
    return () => window.clearInterval(id);
  }, []);
  // Another record's document is not this one's progress
  const mine = progress && (!meetingId || progress.meetingId === meetingId) ? progress : null;
  const plan = mine?.plan ?? null;
  const stage = mine?.stage ?? '';
  // One document at a time: this one waits for another meeting's
  if (meetingId && progress?.waiting?.includes(meetingId)) {
    return (
      <div className="w-72 text-center" role="status">
        <p className="text-sm font-semibold text-gray-900">Документ у черзі</p>
        <p className="mt-1 text-sm text-[color:var(--muted-text)]">Спершу створюється документ іншої наради, потім цей.</p>
        <p className="mt-2 text-xs text-[color:var(--muted-text)]">Можна працювати далі.</p>
      </div>
    );
  }

  if (!plan) {
    const m = stage.match(/(\d+)\/(\d+)$/);
    const pct = m ? Math.round((100 * Number(m[1])) / Number(m[2])) : null;
    return (
      <div className="w-72 text-center" role="status">
        <p className="text-sm font-semibold text-gray-900">Документ створюється</p>
        <p className="mt-1 text-sm text-[color:var(--muted-text)]">{stage ? describe(stage) : 'Підготовка документа'}…</p>
        <div className="mt-3 h-1 w-full overflow-hidden rounded-full bg-[var(--selected)]" aria-hidden>
          <div
            className={`h-1 rounded-full bg-[var(--blue)] transition-all duration-500 ${pct === null ? 'animate-pulse w-1/3' : ''}`}
            style={pct === null ? undefined : { width: `${Math.max(4, pct)}%` }}
          />
        </div>
        <p className="mt-2 text-xs text-[color:var(--muted-text)]">Займає кілька хвилин. Можна працювати далі.</p>
      </div>
    );
  }

  const done = plan.steps.filter((s) => s.done).length;
  const currentIndex = plan.steps.findIndex((s) => !s.done);
  const speakers = plan.steps.map((s, i) => ({ s, i })).filter(({ s }) => s.kind === 'speaker');
  const rest = plan.steps.map((s, i) => ({ s, i })).filter(({ s }) => s.kind !== 'speaker');
  return (
    <section aria-labelledby="doc-progress-title" className="card w-full max-w-[560px] px-7 py-6 flex flex-col gap-4">
      <div className="flex items-center gap-3.5">
        <span className="w-10 h-10 flex-none rounded-full bg-[var(--control-fill)] text-[color:var(--muted-text)] flex items-center justify-center">
          <Clock className="w-5 h-5" aria-hidden="true" />
        </span>
        <div className="flex flex-col gap-0.5" role="status">
          <h2 id="doc-progress-title" className="text-[19px] font-bold text-gray-900">Документ створюється</h2>
          <span className="text-sm text-[color:var(--muted-text)]">
            Крок {plan.step} з {plan.total}
            {plan.minutesLeft ? ` · ще ≈ ${plan.minutesLeft} хв` : ''}
          </span>
        </div>
      </div>
      <div
        role="progressbar"
        aria-label="Створення документа"
        aria-valuenow={Math.round((100 * done) / plan.total)}
        aria-valuemin={0}
        aria-valuemax={100}
        className="h-1.5 rounded-full bg-[var(--control-fill)] overflow-hidden"
      >
        <div className="h-full rounded-full bg-[var(--blue)] transition-all duration-500" style={{ width: `${Math.max(3, (100 * done) / plan.total)}%` }} />
      </div>
      {/* The rows' rounded backgrounds stand 10 px past the text on each side:
          the list widens by as much so its scroll box does not cut them */}
      <ol className="-mx-2.5 flex flex-col gap-0.5 max-h-[320px] overflow-y-auto custom-scrollbar">
        {speakers.length > 0 && <li className="px-2.5 pb-1.5 text-xs font-semibold text-[color:var(--muted-text)]">Підсумок кожного доповідача</li>}
        {speakers.map(({ s, i }) => (
          <StepRow key={i} step={s} current={i === currentIndex} />
        ))}
        {rest.length > 0 && speakers.length > 0 && <li className="px-2.5 pt-2.5 pb-1.5 text-xs font-semibold text-[color:var(--muted-text)]">Наприкінці</li>}
        {rest.map(({ s, i }) => (
          <StepRow key={i} step={s} current={i === currentIndex} />
        ))}
      </ol>
      <div className="flex flex-col gap-1.5 pt-3.5 border-t border-[color:var(--hairline)]">
        <p className="text-[13.5px] leading-snug text-gray-900">
          Поки документ створюється, стенограму можна перевіряти далі. Правки, зроблені зараз, увійдуть у документ після його оновлення.
        </p>
        {plan.minutesLeft ? (
          <p className="text-[12.5px] leading-snug text-[color:var(--muted-text)]">Час розраховано за швидкістю попередніх кроків на цьому Mac.</p>
        ) : null}
      </div>
      <div>
        <button
          type="button"
          onClick={() => window.dispatchEvent(new CustomEvent(SHOW_TRANSCRIPT_EVENT))}
          className="accent-button h-[34px] px-3.5 text-[13.5px] font-semibold"
        >
          Перевіряти стенограму
        </button>
      </div>
    </section>
  );
}
