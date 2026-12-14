"use client";

import { useEffect, useReducer } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

/** What each record needs next: one state, the same words in every list */

export type DocumentState = 'none' | 'creating' | 'ready' | 'stale' | 'failed';

export interface RecordState {
  approved: boolean;
  /** Share of the transcript read or checked, 0–1; null for a record without lines */
  read: number | null;
  document: DocumentState;
  /** The recording's folder holds no sound */
  soundMissing: boolean;
  /** Not one line with words in it */
  noText?: boolean;
}

export interface PlanStep {
  kind: 'speaker' | 'items' | 'overall' | 'control';
  name: string | null;
  done: boolean;
}

export interface DocumentPlan {
  step: number;
  total: number;
  minutesLeft: number | null;
  steps: PlanStep[];
}

export interface DocumentProgress {
  meetingId: string;
  stage: string;
  plan: DocumentPlan | null;
  /** Meetings whose document waits for this one (one document at a time) */
  waiting?: string[];
}

/** action: the next step is the secretary's; progress: it passes by itself; quiet: nothing to do */
export type Tone = 'action' | 'progress' | 'update' | 'problem' | 'done' | 'quiet';
export type StatusIcon = 'read' | 'clock' | 'refresh' | 'approve' | 'create' | 'check' | 'alert' | 'empty';
/** Where the record opens for its next step; `update` also refreshes the document there */
export type NextStep = 'transcript' | 'document' | 'update';

export interface RecordStatus {
  tone: Tone;
  icon: StatusIcon;
  /** Short, for lists: a state, never an order («Чекає затвердження», not «Затвердьте») */
  chip: string;
  /** A sentence, for «Потребують уваги» */
  line: string;
  /** Under the title: the document being made while the transcript waits */
  note?: string;
  action?: { label: string; step: NextStep };
  /** Shown in «Потребують уваги» */
  needsAttention: boolean;
}

const percent = (share: number) => `${Math.floor(share * 100)}%`;

/** «Документ створюється: крок 4 з 9, ще ≈ 8 хв»; «Документ у черзі» while another one is made */
export function documentProgressText(progress: DocumentProgress | null | undefined, queued = false): { short: string; long: string } {
  if (queued) return { short: 'Документ у черзі', long: 'Спершу створюється документ іншої наради, потім цей.' };
  const plan = progress?.plan;
  const left = plan?.minutesLeft ? `ще ≈ ${plan.minutesLeft} хв` : '';
  if (!plan) return { short: 'Документ створюється', long: 'Документ створюється.' };
  return {
    short: left ? `Документ створюється · ≈ ${plan.minutesLeft} хв` : 'Документ створюється',
    long: `Крок ${plan.step} з ${plan.total}${left ? `, ${left}` : ''}.`,
  };
}

export function recordStatus(meetingId: string, state: RecordState | undefined, anyProgress?: DocumentProgress | null): RecordStatus | null {
  if (!state) return null;
  const progress = anyProgress?.meetingId === meetingId ? anyProgress : null;
  const queued = !!anyProgress?.waiting?.includes(meetingId);
  if (state.approved) {
    return { tone: 'done', icon: 'check', chip: 'Затверджено', line: 'Затверджено.', needsAttention: false };
  }
  if (state.noText) {
    // Silence or speech too quiet to recognise: a state of its own, not «nothing», so the column has no gaps
    return { tone: 'quiet', icon: 'empty', chip: 'Без тексту', line: 'У записі не розпізнано жодного слова.', needsAttention: false };
  }
  const creating = state.document === 'creating';
  const doc = documentProgressText(creating ? progress : null, creating && queued);
  if (state.soundMissing) {
    return {
      tone: 'problem',
      icon: 'alert',
      chip: 'Звук не збережено',
      line: 'Текст збережено, звуку немає: спікерів не розрізнено. Стенограму можна перевіряти.',
      note: creating ? doc.short : undefined,
      action: { label: state.read !== null && state.read < 0.999 ? 'Перевірити стенограму' : 'Відкрити запис', step: 'transcript' },
      needsAttention: true,
    };
  }
  if (state.read !== null && state.read < 0.999) {
    const started = state.read > 0;
    return {
      tone: 'action',
      icon: 'read',
      chip: started ? `Перевірено ${percent(state.read)}` : 'Не перевірено',
      line: started ? `Перевірено ${percent(state.read)} стенограми.` : 'Стенограму ще не перевірено.',
      note: creating ? (queued ? doc.short : progress?.plan?.minutesLeft ? `Документ створюється: ще ≈ ${progress.plan.minutesLeft} хв` : 'Документ створюється') : undefined,
      action: { label: started ? 'Продовжити перевірку' : 'Почати перевірку', step: 'transcript' },
      needsAttention: true,
    };
  }
  switch (state.document) {
    case 'creating':
      return {
        tone: 'progress',
        icon: 'clock',
        // The chip keeps one width in «Записи»: the minutes go to the grey line under the title
        chip: queued ? doc.short : 'Документ створюється',
        note: !queued && progress?.plan?.minutesLeft ? `ще ≈ ${progress.plan.minutesLeft} хв` : undefined,
        line: `${doc.long} Коли документ буде готовий, з’явиться сповіщення.`,
        needsAttention: false,
      };
    case 'stale':
      return {
        tone: 'update',
        icon: 'refresh',
        chip: 'Документ застарів',
        line: 'Стенограму змінено після створення документа. Оновіть документ, щоб правки увійшли до нього.',
        action: { label: 'Оновити документ', step: 'update' },
        needsAttention: true,
      };
    case 'failed':
      return {
        tone: 'problem',
        icon: 'alert',
        chip: 'Документ не створено',
        line: 'Документ не створено. Причину записано в журналі програми.',
        action: { label: 'Перейти до документа', step: 'document' },
        needsAttention: true,
      };
    case 'ready':
      return {
        tone: 'action',
        icon: 'approve',
        chip: 'Чекає затвердження',
        line: 'Стенограму перевірено, документ створено. Перегляньте його та затвердьте.',
        action: { label: 'Відкрити документ', step: 'document' },
        needsAttention: true,
      };
    default:
      // A record without lines has nothing to do yet
      if (state.read === null) return null;
      return {
        tone: 'action',
        icon: 'create',
        chip: 'Без документа',
        line: 'Стенограму перевірено, документ ще не створено.',
        action: { label: 'Перейти до документа', step: 'document' },
        needsAttention: true,
      };
  }
}

/** The approval as the meeting list has it now (it changes before the store asks again) */
export function withApproval(state: RecordState | undefined, status?: string): RecordState | undefined {
  if (status === 'approved') {
    const base: RecordState = state ?? { approved: true, read: null, document: 'none', soundMissing: false };
    return { ...base, approved: true };
  }
  if (state && status === 'draft') return { ...state, approved: false };
  return state;
}

/** Opens a record on the tab its next step needs */
export function openRecordAt(push: (href: string) => void, meetingId: string, step: NextStep) {
  try {
    window.localStorage.setItem(`protokol.step.${meetingId}`, step === 'transcript' ? 'transcript' : 'document');
    if (step === 'update') window.sessionStorage.setItem(`protokol.next.${meetingId}`, 'update');
  } catch {
    // the record opens where it was left: fine
  }
  push(`/meeting-details?id=${meetingId}`);
}

/** The one-shot «Оновити документ» pressed in a list, taken by the record's page */
export function takeNextStep(meetingId: string): NextStep | null {
  try {
    const key = `protokol.next.${meetingId}`;
    const next = window.sessionStorage.getItem(key);
    window.sessionStorage.removeItem(key);
    return next === 'update' ? 'update' : null;
  } catch {
    return null;
  }
}

// ---------- One store for every list (sidebar, «Сьогодні», «Записи») ----------

let states: Record<string, RecordState> = {};
let progress: DocumentProgress | null = null;
const listeners = new Set<() => void>();
let statesTimer: number | null = null;
let progressTimer: number | null = null;
let wired = false;

const notify = () => listeners.forEach((l) => l());

async function loadStates() {
  try {
    states = await invoke<Record<string, RecordState>>('api_record_states');
    notify();
  } catch {
    // the lists keep what they had
  }
  if (statesTimer !== null) window.clearTimeout(statesTimer);
  // Edits and approvals refresh it by their events; this catches the rest
  if (listeners.size > 0) statesTimer = window.setTimeout(() => void loadStates(), 60_000);
  watchProgress();
}

async function loadProgress() {
  progressTimer = null;
  let next: DocumentProgress | null = null;
  try {
    next = await invoke<DocumentProgress | null>('api_document_progress');
  } catch {
    next = null;
  }
  const finished = progress !== null && next === null;
  progress = next;
  notify();
  if (finished) await loadStates();
  else watchProgress();
}

/** While a document is being made, its step and time are read every few seconds */
function watchProgress() {
  const busy = progress !== null || Object.values(states).some((s) => s.document === 'creating');
  if (!busy || listeners.size === 0 || progressTimer !== null) return;
  progressTimer = window.setTimeout(() => void loadProgress(), 3000);
}

/** Lists ask again now (after an edit, an approval, a new record) */
export function refreshRecordStates() {
  void loadStates();
}

function wire() {
  if (wired || typeof window === 'undefined') return;
  wired = true;
  window.addEventListener('protokol:review-changed', refreshRecordStates);
  window.addEventListener('protokol:records-changed', refreshRecordStates);
  window.addEventListener('focus', refreshRecordStates);
  void listen('document-finished', refreshRecordStates).catch(() => {});
  void listen('document-started', refreshRecordStates).catch(() => {});
}

export function useRecordStates(): { states: Record<string, RecordState>; progress: DocumentProgress | null } {
  const [, rerender] = useReducer((n: number) => n + 1, 0);
  useEffect(() => {
    wire();
    listeners.add(rerender);
    if (listeners.size === 1) void loadStates();
    else rerender();
    return () => {
      listeners.delete(rerender);
    };
  }, []);
  return { states, progress };
}
