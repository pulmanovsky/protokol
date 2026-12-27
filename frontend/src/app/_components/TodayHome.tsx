'use client';

import { useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useRouter } from 'next/navigation';
import { useSidebar } from '@/components/Sidebar/SidebarProvider';
import { CalendarEvent, PENDING_MEETING_TITLE_KEY, formatTime } from '@/components/CalendarReminder';
import { PermissionWarning } from '@/components/PermissionWarning';
import { usePermissionCheck } from '@/hooks/usePermissionCheck';
import { lacks, useAccess } from '@/lib/access';
import { useAudioSources } from '@/lib/audioSources';
import { PageHeader } from '@/components/PageHeader';
import { Clock } from 'lucide-react';
import { isMeetUrl, openCallLink, openMeet, watchCalendarEnd } from '@/lib/meet';
import { toast } from '@/lib/notice';
import type { CurrentMeeting } from '@/components/Sidebar/SidebarProvider';
import { openRecordAt, recordStatus, refreshRecordStates, useRecordStates, withApproval, type NextStep } from '@/lib/recordState';
import { StatusIconOf } from '@/components/RecordStatus';
import { openSettings } from '@/lib/settingsWindow';
import { openAttentionRecords } from '@/lib/meetingEvents';
import { TodayStats } from './TodayStats';

interface CalendarStatusLite {
  settings?: { ics_url: string | null };
  has_imported_file?: boolean;
  upcoming: CalendarEvent[];
}

const RECENT_LIMIT = 5;
/** «Потребують уваги» lists this many; the rest are a filter in «Записи» */
const ATTENTION_LIMIT = 3;

function formatDuration(seconds?: number | null): string {
  if (!seconds || seconds <= 0) return '';
  const minutes = Math.max(1, Math.round(seconds / 60));
  return minutes >= 60 ? `${Math.floor(minutes / 60)} год ${minutes % 60} хв` : `${minutes} хв`;
}

function isSameDay(a: Date, b: Date): boolean {
  return a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
}

/** "через 12 хв" badge parts for the next meeting */
function countdown(start: Date, now: Date): { top: string; value: string } {
  const minutes = Math.round((start.getTime() - now.getTime()) / 60000);
  if (minutes <= 0) return { top: 'ЗАРАЗ', value: formatTime(start.toISOString()) };
  if (minutes < 60) return { top: 'ЧЕРЕЗ', value: `${minutes} хв` };
  // «21 год» does not fit the 64 pt tile: from 10 hours on, the day and the time
  const hours = Math.round(minutes / 60);
  if (hours < 10) return { top: 'ЧЕРЕЗ', value: `${hours} год` };
  return { top: start.toLocaleDateString('uk-UA', { weekday: 'short' }).toUpperCase(), value: formatTime(start.toISOString()) };
}

function callService(url: string | null): string | null {
  if (!url) return null;
  try {
    const host = new URL(url).hostname;
    if (host.includes('meet.google')) return 'Google Meet';
    if (host.includes('zoom')) return 'Zoom';
    if (host.includes('teams')) return 'Microsoft Teams';
    return host.replace(/^www\./, '');
  } catch {
    return null;
  }
}

function meetingDate(iso: string | undefined, now: Date): string {
  if (!iso) return '';
  const date = new Date(iso);
  if (isSameDay(date, now)) return `сьогодні, ${formatTime(iso)}`;
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (isSameDay(date, yesterday)) return `вчора, ${formatTime(iso)}`;
  return date.toLocaleDateString('uk-UA', { day: 'numeric', month: 'long' });
}

export function TodayHome() {
  const router = useRouter();
  const { meetings, handleRecordingToggle, setCurrentMeeting } = useSidebar();
  const devices = usePermissionCheck();
  const { checkPermissions, isChecking } = devices;
  // A device in the list is not yet macOS's leave to record from it
  const [access, lookAtAccess] = useAccess();
  const [audioSources] = useAudioSources();
  const micNotAllowed = audioSources.micEnabled && lacks(access?.microphone);
  const soundNotAllowed = audioSources.systemEnabled && lacks(access?.system_sound);
  // With the microphone switched off in the sources nothing is said about it
  const hasMicrophone = !audioSources.micEnabled || (devices.hasMicrophone && !micNotAllowed);
  const hasSystemAudio = devices.hasSystemAudio && !soundNotAllowed;
  const [events, setEvents] = useState<CalendarEvent[]>([]);
  // No calendar yet: the empty card says where to add one
  const [calendarSet, setCalendarSet] = useState(true);
  const [now, setNow] = useState(() => new Date());

  useEffect(() => {
    const read = () =>
      invoke<CalendarStatusLite>('api_calendar_status')
        .then((status) => {
          setEvents(status?.upcoming ?? []);
          setCalendarSet(!!status?.settings?.ics_url || !!status?.has_imported_file);
        })
        .catch((error) => console.error('Failed to load calendar', error));
    void read();
    // The calendar is read again every few minutes in the background: a page
    // left open takes what it has now (kept in memory, no network here)
    const timer = setInterval(() => {
      setNow(new Date());
      void read();
    }, 30_000);
    return () => clearInterval(timer);
  }, []);

  const todayEvents = useMemo(
    () => events.filter((e) => isSameDay(new Date(e.start), now)).sort((a, b) => a.start.localeCompare(b.start)),
    [events, now],
  );

  // Next = the first event that has not ended yet, up to a day ahead
  const next = useMemo(
    () =>
      events
        .filter((e) => new Date(e.end ?? e.start).getTime() >= now.getTime() && new Date(e.start).getTime() < now.getTime() + 24 * 60 * 60 * 1000)
        .sort((a, b) => a.start.localeCompare(b.start))[0] ?? null,
    [events, now],
  );

  // What each record needs next; «Потребують уваги» holds those waiting for the secretary
  const { states: recordStates, progress: docProgress } = useRecordStates();
  useEffect(() => refreshRecordStates(), []);
  const statusOf = (meeting: CurrentMeeting) => recordStatus(meeting.id, withApproval(recordStates[meeting.id], meeting.status), docProgress);
  const waiting = meetings
    .map((meeting) => ({ meeting, status: statusOf(meeting) }))
    .filter((x): x is { meeting: CurrentMeeting; status: NonNullable<ReturnType<typeof statusOf>> } => !!x.status?.needsAttention);
  // «Останні записи»: the latest records that are not already in «Потребують уваги»
  const recent = meetings.filter((meeting) => !statusOf(meeting)?.needsAttention).slice(0, RECENT_LIMIT);
  const openRecord = (meeting: CurrentMeeting, step: NextStep) => {
    setCurrentMeeting({ id: meeting.id, title: meeting.title });
    openRecordAt(router.push, meeting.id, step);
  };

  // A meeting without a call link (in the room): recorded by this press; once
  // its time is over, the offer to end the recording appears
  const recordEvent = (event: CalendarEvent) => {
    sessionStorage.setItem(PENDING_MEETING_TITLE_KEY, event.title);
    handleRecordingToggle();
    watchCalendarEnd(event.title, event.end);
  };

  // Zoom, Teams: their own app, then the offer to start the recording.
  // Google Meet links never leave Protokol (joinInApp)
  const openCall = (event: CalendarEvent) => {
    openCallLink(event.meeting_url!, event.title, event.end).catch((error) => toast.error(`${error}`));
  };

  // Google Meet: Protokol's own Meet window; the recording is offered there once the call starts
  const joinInApp = (url: string | null, title?: string) => {
    openMeet(url, title).catch((error) => toast.error(`${error}`));
  };

  // Short, so it fits beside the name and the buttons: «вт, 15 грудня»
  const today = now.toLocaleDateString('uk-UA', { weekday: 'short', day: 'numeric', month: 'long' });

  return (
    <div className="@container flex-1 min-w-0 h-full flex flex-col">
      <PageHeader title="Сьогодні" subtitle={today} />
      {/* The page fills the window: the two bottom cards reach down to 20 from its edge
          (the same 20 as beside them); a longer page scrolls as before */}
      <div className="flex-1 min-h-0 overflow-y-auto custom-scrollbar flex flex-col">
      <div className="page-pad under-toolbar flex-1 flex flex-col gap-2.5">

        {!isChecking && (!hasMicrophone || !hasSystemAudio) && (
          <PermissionWarning
            hasMicrophone={hasMicrophone}
            hasSystemAudio={hasSystemAudio}
            micNotAllowed={micNotAllowed}
            micEnabled={audioSources.micEnabled}
            systemEnabled={audioSources.systemEnabled}
            needsAccess={micNotAllowed || soundNotAllowed}
            onRecheck={() => {
              void lookAtAccess(true);
              void checkPermissions();
            }}
            isRechecking={isChecking}
          />
        )}

        {next && (
          <section aria-label="Наступна зустріч" className="card p-4 flex items-center justify-between gap-4 flex-wrap">
            <div className="flex items-center gap-4 min-w-0">
              <div className="w-16 h-16 rounded-[10px] bg-[var(--system-fill)] flex flex-col items-center justify-center flex-shrink-0">
                <span className="text-[11px] font-bold text-[color:var(--muted-text)]">{countdown(new Date(next.start), now).top}</span>
                <span className="text-xl font-bold leading-tight text-gray-900 tabular-nums whitespace-nowrap">{countdown(new Date(next.start), now).value}</span>
              </div>
              <div className="flex flex-col gap-1 min-w-0">
                <span className="text-[13px] font-semibold text-[color:var(--muted-text)]">Наступна зустріч</span>
                <span className="text-xl font-bold tracking-[-0.3px] text-gray-900 truncate">{next.title}</span>
                <span className="text-sm text-[color:var(--muted-text)] tabular-nums">
                  {formatTime(next.start)}
                  {next.end ? ` — ${formatTime(next.end)}` : ''}
                  {callService(next.meeting_url) ? ` · ${callService(next.meeting_url)}` : next.location ? ` · ${next.location}` : ''}
                </span>
              </div>
            </div>
            {/* A call is only joined here: the recording is offered once the call
                starts and begins only when «Почати запис» is pressed. The page's
                one blue button */}
            <div className="flex gap-2.5 flex-wrap">
              {next.meeting_url && isMeetUrl(next.meeting_url) ? (
                <button type="button" onClick={() => joinInApp(next.meeting_url, next.title)} className="accent-button ctl-36 btn-224">
                  Приєднатися в Протоколі
                </button>
              ) : next.meeting_url ? (
                <button type="button" onClick={() => openCall(next)} className="accent-button ctl-36 btn-224">
                  Відкрити дзвінок
                </button>
              ) : (
                <button type="button" onClick={() => recordEvent(next)} className="record-button ctl-36 btn-224">
                  <span className="w-2.5 h-2.5 rounded-full bg-white" aria-hidden="true" />
                  Записати цю зустріч
                </button>
              )}
            </div>
          </section>
        )}

        {waiting.length > 0 && (
          <section aria-labelledby="attention-title" className="card px-4 pt-4 pb-1 flex flex-col">
            <div className="flex items-baseline justify-between gap-3 mb-1">
              <h2 id="attention-title" className="text-[13px] font-bold text-gray-900">Потребують уваги</h2>
              {waiting.length > ATTENTION_LIMIT && (
                <button type="button" onClick={() => openAttentionRecords(router)} className="text-[13px] font-semibold text-[color:var(--blue)] hover:underline">
                  Усі записи, що потребують уваги
                </button>
              )}
            </div>
            <div className="attention-list">
            {waiting.slice(0, ATTENTION_LIMIT).map(({ meeting, status }) => {
              const read = recordStates[meeting.id]?.read ?? null;
              const duration = formatDuration(meeting.durationSeconds);
              return (
                <div key={meeting.id} className="attention-row py-3 border-b border-[color:var(--hairline)] last:border-b-0">
                  <span className={`rs-badge rs-${status.tone}`}>
                    <StatusIconOf status={status} className="w-[18px] h-[18px]" />
                  </span>
                  <div className="min-w-0 flex flex-col gap-1">
                    <div className="flex items-baseline gap-2.5 flex-wrap min-w-0">
                      <span className="text-[13px] font-semibold text-gray-900 truncate">{meeting.title}</span>
                      <span className="text-[13px] text-[color:var(--muted-text)] whitespace-nowrap">
                        {meeting.createdAt ? meetingDate(meeting.createdAt, now) : ''}
                        {duration ? ` · ${duration}` : ''}
                      </span>
                    </div>
                    <span className="text-[13px] text-gray-900">{status.line}</span>
                    {(status.icon === 'read' || status.note) && (
                      <div className="flex items-center gap-2.5 flex-wrap">
                        {status.icon === 'read' && read !== null && (
                          <div
                            role="progressbar"
                            aria-label="Перевірено стенограми"
                            aria-valuenow={Math.floor(read * 100)}
                            aria-valuemin={0}
                            aria-valuemax={100}
                            className="h-[5px] w-full max-w-[220px] rounded-full bg-[var(--control-fill)] overflow-hidden"
                          >
                            <div className="h-full bg-[var(--blue)]" style={{ width: `${Math.max(2, read * 100)}%` }} />
                          </div>
                        )}
                        {status.note && (
                          <span className="inline-flex items-center gap-1.5 text-[12px] text-[color:var(--muted-text)]">
                            <Clock className="w-3 h-3" aria-hidden="true" />
                            {status.note}
                          </span>
                        )}
                      </div>
                    )}
                  </div>
                  {status.action && (
                    <button
                      type="button"
                      onClick={() => openRecord(meeting, status.action!.step)}
                      className="secondary-button attention-action ctl-36 btn-224"
                    >
                      {status.action.label}
                    </button>
                  )}
                </div>
              );
            })}
            </div>
          </section>
        )}

        {/* Two equal cards side by side where both have room (the content's
            width, not the window's) */}
        <div className="flex-1 grid gap-2.5 grid-cols-1 @[640px]:grid-cols-2">
          <section aria-label="З календаря" className="card p-4 flex flex-col min-w-0">
            <h2 className="text-[13px] font-bold text-gray-900 mb-2">З календаря</h2>
            {todayEvents.length === 0 ? (
              calendarSet ? (
                <p className="py-2 text-sm text-[color:var(--muted-text)]">Сьогодні зустрічей у календарі немає</p>
              ) : (
                <div className="flex flex-col items-start gap-2 py-2">
                  <p className="text-sm text-[color:var(--muted-text)]">Календар не підключено. Зустрічі з нього з’являться тут із кнопкою запису.</p>
                  <button type="button" onClick={() => openSettings('section=meetings')} className="secondary-button ctl-36 btn-224">
                    Підключити календар
                  </button>
                </div>
              )
            ) : (
              todayEvents.map((event) => {
                const past = new Date(event.end ?? event.start).getTime() < now.getTime();
                const isNext = next?.uid === event.uid;
                return (
                  <div key={event.uid} className="today-row flex gap-3.5">
                    <span className={`w-12 text-sm tabular-nums ${isNext ? 'font-bold text-gray-900' : 'text-[color:var(--muted-text)]'}`}>
                      {formatTime(event.start)}
                    </span>
                    <span className={`text-sm truncate ${past ? 'text-[color:var(--muted-text)]' : isNext ? 'font-semibold text-gray-900' : 'text-gray-900'}`}>
                      {event.title}
                    </span>
                  </div>
                );
              })
            )}
          </section>

          <section aria-label="Останні записи" className="card p-4 flex flex-col min-w-0">
            <h2 className="text-[13px] font-bold text-gray-900 mb-2">Останні записи</h2>
            {recent.length === 0 ? (
              <p className="py-2 text-sm text-[color:var(--muted-text)]">{meetings.length > 0 ? 'Усі записи зараз у списку «Потребують уваги»' : 'Ще немає записів'}</p>
            ) : (
              recent.map((meeting) => (
                <button
                  key={meeting.id}
                  type="button"
                  onClick={() => {
                    setCurrentMeeting({ id: meeting.id, title: meeting.title });
                    router.push(`/meeting-details?id=${meeting.id}`);
                  }}
                  className="today-row grid grid-cols-[minmax(0,1fr)_auto] gap-x-3 items-baseline content-start text-left hover:opacity-80"
                >
                  {/* One line, as the rows of «З календаря» beside it: the name as
                      plain as theirs, the date in the size of their time. No state:
                      the records that need something are in «Потребують уваги» */}
                  <span className="text-[13px] text-gray-900 truncate">{meeting.title}</span>
                  <span className="text-[13px] text-[color:var(--muted-text)] whitespace-nowrap">{meetingDate(meeting.createdAt, now)}</span>
                </button>
              ))
            )}
          </section>
        </div>

        {/* The day first, the week's numbers under it */}
        {meetings.length > 0 && <TodayStats meetings={meetings} now={now} />}
      </div>
      </div>
    </div>
  );
}
