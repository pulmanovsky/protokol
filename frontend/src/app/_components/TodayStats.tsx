'use client';

import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { CurrentMeeting } from '@/components/Sidebar/SidebarProvider';
import { recordedTime, shortTime } from '@/lib/recordedTime';
import { MIN_HOURS, STATUS_CHANGED, loadStatus, num, type Quality, type QualityMeeting, type Status } from '@/lib/learning';

const DAY = 24 * 60 * 60 * 1000;

/** Monday 00:00 of the week `d` is in (the week starts on Monday here) */
function weekStart(d: Date): Date {
  const start = new Date(d.getFullYear(), d.getMonth(), d.getDate());
  start.setDate(start.getDate() - ((start.getDay() + 6) % 7));
  return start;
}

/** Local `YYYY-MM-DD`, as the quality report dates its meetings */
function isoDay(d: Date): string {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

/** Corrected words per 100 over several meetings, longer meetings weighing more (as Settings → Пам'ять) */
function pooled(ms: QualityMeeting[]): number | null {
  const words = ms.reduce((n, m) => n + m.words, 0);
  if (!words) return null;
  return ms.reduce((n, m) => n + (m.corrected * m.words) / 100, 0) * (100 / words);
}

function Tile({ label, value, lines }: { label: string; value: string; lines: (string | null)[] }) {
  return (
    <section className="card memory-tile">
      <span className="memory-tile-label">{label}</span>
      <b>{value}</b>
      {lines.filter(Boolean).map((line) => (
        <span key={line}>{line}</span>
      ))}
    </section>
  );
}

/**
 * «Сьогодні»: the week in four numbers, tiles as in «Словник» — meetings
 * recorded and time recorded since Monday (beside the same days of last
 * week), the share of words corrected in checked transcripts over the last
 * seven days (beside the seven before) and the checked speech gathered
 * towards the next training of recognition on this Mac.
 */
export function TodayStats({ meetings, now }: { meetings: CurrentMeeting[]; now: Date }) {
  const [quality, setQuality] = useState<Quality | null>(null);
  const [learning, setLearning] = useState<Status | null>(null);

  useEffect(() => {
    invoke<Quality>('api_learning_quality').then(setQuality).catch(() => setQuality(null));
    const read = () => loadStatus().then(setLearning).catch(() => setLearning(null));
    void read();
    window.addEventListener(STATUS_CHANGED, read);
    return () => window.removeEventListener(STATUS_CHANGED, read);
  }, []);

  // This week so far beside the same days of last week (Monday up to this
  // moment a week ago), so a week that has just begun does not look like a fall
  const thisWeek = weekStart(now).getTime();
  const lastWeek = thisWeek - 7 * DAY;
  const weekAgo = now.getTime() - 7 * DAY;
  const at = (m: CurrentMeeting) => (m.createdAt ? new Date(m.createdAt).getTime() : NaN);
  const inThis = meetings.filter((m) => at(m) >= thisWeek);
  const inLast = meetings.filter((m) => at(m) >= lastWeek && at(m) < weekAgo);
  const seconds = (ms: CurrentMeeting[]) => ms.reduce((n, m) => n + (m.durationSeconds ?? 0), 0);
  const recorded = recordedTime(seconds(inThis));

  // Checked meetings of the last seven days, and of the seven before
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const from = isoDay(new Date(today - 6 * DAY));
  const before = isoDay(new Date(today - 13 * DAY));
  const recent = pooled(quality?.meetings.filter((m) => m.date >= from) ?? []);
  const earlier = pooled(quality?.meetings.filter((m) => m.date >= before && m.date < from) ?? []);

  let training: { value: string; lines: (string | null)[] };
  if (!learning) training = { value: '—', lines: ['год перевірено', 'до наступного навчання'] };
  else if (!learning.can_train_here) training = { value: '—', lines: ['на цьому Маці', 'не навчається'] };
  else if (learning.mode === 'off') training = { value: 'Вимкнено', lines: ['у Налаштуваннях', 'розділ «Пам’ять»'] };
  else if (learning.running) training = { value: 'Іде', lines: ['навчання моделі', 'на цьому Маці'] };
  else
    training = {
      value: `${num(Math.min(learning.new_hours, MIN_HOURS))} з ${MIN_HOURS}`,
      lines: ['год перевірено', learning.new_hours >= MIN_HOURS ? 'набралося для навчання' : 'до наступного навчання'],
    };

  return (
    <div className="today-stats" aria-label="Статистика">
      <Tile label="Наради" value={String(inThis.length)} lines={['записано з понеділка', `тиждень тому ${inLast.length}`]} />
      <Tile
        label="Запис"
        value={recorded.value}
        lines={[`${recorded.unit} з понеділка`, `тиждень тому ${shortTime(seconds(inLast))}`]}
      />
      <Tile
        label="Виправлено"
        value={recent == null ? '—' : `${num(recent)}%`}
        lines={[recent == null ? 'немає перевірених за тиждень' : 'слів у стенограмах', earlier == null ? null : `тиждень тому ${num(earlier)}%`]}
      />
      <Tile label="Навчання моделі" value={training.value} lines={training.lines} />
    </div>
  );
}
