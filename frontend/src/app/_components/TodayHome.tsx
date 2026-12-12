'use client';

import { FormEvent, useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useRouter } from 'next/navigation';
import { useSidebar } from '@/components/Sidebar/SidebarProvider';
import { CalendarEvent, PENDING_MEETING_TITLE_KEY, formatTime } from '@/components/CalendarReminder';
import { PermissionWarning } from '@/components/PermissionWarning';
import { usePermissionCheck } from '@/hooks/usePermissionCheck';
import { lacks, useAccess } from '@/lib/access';
import { useAudioSources } from '@/lib/audioSources';
import { SourcePicker } from '@/components/audio/SourcePicker';
import { Clock, Link2, Upload, Video } from 'lucide-react';
import { isMeetUrl, openCallLink, openMeet, watchCalendarEnd } from '@/lib/meet';
import { toast } from '@/lib/notice';
import { useConfig } from '@/contexts/ConfigContext';
import { useImportDialog } from '@/contexts/ImportDialogContext';
import type { CurrentMeeting } from '@/components/Sidebar/SidebarProvider';
import { openRecordAt, recordStatus, refreshRecordStates, useRecordStates, withApproval, type NextStep } from '@/lib/recordState';
import { RecordStatusLine, StatusIconOf } from '@/components/RecordStatus';
import { openSettings } from '@/lib/settingsWindow';
import { openAttentionRecords } from '@/lib/meetingEvents';

interface CalendarStatusLite {
  settings?: { ics_url: string | null };
  has_imported_file?: boolean;
  upcoming: CalendarEvent[];
}

const RECENT_LIMIT = 5;
/** «Потребують уваги» lists this many; the rest are a filter in «Записи» */
const ATTENTION_LIMIT = 5;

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
  const hours = Math.round(minutes / 60);
  if (hours < 24) return { top: 'ЧЕРЕЗ', value: `${hours} год` };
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
  const { betaFeatures } = useConfig();
  const { openImportDialog } = useImportDialog();
  const router = useRouter();
  const { meetings, handleRecordingToggle, setCurrentMeeting } = useSidebar();
  const devices = usePermissionCheck();
  const { checkPermissions, isChecking } = devices;
  // A device in the list is not yet macOS's leave to record from it
  const [access, lookAtAccess] = useAccess();
  const [audioSources] = useAudioSources();
  const micNotAllowed = audioSources.micEnabled && lacks(access?.microphone);
  const soundNotAllowed = audioSources.systemEnabled && lacks(access?.system_sound);
  const hasMicrophone = devices.hasMicrophone && !micNotAllowed;
  const hasSystemAudio = devices.hasSystemAudio && !soundNotAllowed;
  const [events, setEvents] = useState<CalendarEvent[]>([]);
  // No calendar yet: the empty card says where to add one
  const [calendarSet, setCalendarSet] = useState(true);
  const [now, setNow] = useState(() => new Date());

  useEffect(() => {
    invoke<CalendarStatusLite>('api_calendar_status')
      .then((status) => {
        setEvents(status?.upcoming ?? []);
        setCalendarSet(!!status?.settings?.ics_url || !!status?.has_imported_file);
      })
      .catch((error) => console.error('Failed to load calendar', error));
    const timer = setInterval(() => setNow(new Date()), 30_000);
    return () => clearInterval(timer);
  }, []);

  const todayEvents = useMemo(
    () => events.filter((e) => isSameDay(new Date(e.start), now)).sort((a, b) => a.start.localeCompare(b.start)),
    [events, now],
  );

  // Next = the first event that has not ended yet
  const next = useMemo(
    () =>
      events
        .filter((e) => new Date(e.end ?? e.start).getTime() >= now.getTime())
        .sort((a, b) => a.start.localeCompare(b.start))[0] ?? null,
    [events, now],
  );

  const recent = meetings.slice(0, RECENT_LIMIT);

  // What each record needs next; «Потребують уваги» holds those waiting for the secretary
  const { states: recordStates, progress: docProgress } = useRecordStates();
  useEffect(() => refreshRecordStates(), []);
  const statusOf = (meeting: CurrentMeeting) => recordStatus(meeting.id, withApproval(recordStates[meeting.id], meeting.status), docProgress);
  const waiting = meetings
    .map((meeting) => ({ meeting, status: statusOf(meeting) }))
    .filter((x): x is { meeting: CurrentMeeting; status: NonNullable<ReturnType<typeof statusOf>> } => !!x.status?.needsAttention);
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

  // A Google Meet link from mail or a messenger: pasted here, it opens in
  // Protokol's Meet window instead of a browser (where the recording would
  // have no participants' names)
  const [meetLink, setMeetLink] = useState('');
  const [joining, setJoining] = useState(false);
  const joinByLink = async (e: FormEvent) => {
    e.preventDefault();
    const target = meetLink.trim();
    if (!target || joining) return;
    setJoining(true);
    try {
      await invoke('meet_go', { target, title: null });
      setMeetLink('');
    } catch (error) {
      toast.error(typeof error === 'string' ? error : 'Не вдалося відкрити нараду');
    } finally {
      setJoining(false);
    }
  };

  const today = now.toLocaleDateString('uk-UA', { weekday: 'long', day: 'numeric', month: 'long' });

  return (
    // Narrower than 640 px: the buttons go under the title in one row,
    // «Google Meet» as an icon and the sources button shorter
    <div className="@container flex-1 min-w-0 h-full overflow-y-auto custom-scrollbar">
      <div className="page-pad flex flex-col gap-6">
        <header data-tauri-drag-region data-notice-anchor className="flex items-center justify-between gap-4">
          <div className="flex flex-none flex-col gap-0.5">
            <h1 data-tauri-drag-region className="text-[26px] font-bold tracking-[-0.4px] text-gray-900">Сьогодні</h1>
            <span data-tauri-drag-region className="text-sm text-[color:var(--muted-text)]">{today}</span>
          </div>
          {/* Always one row beside the title, as a toolbar: where the content is
              narrower than 760 pt the sources button and «Google Meet» show only
              their icons; nothing moves to a second line */}
          <div className="ml-auto flex min-w-0 items-center justify-end gap-2">
            {betaFeatures.importAndRetranscribe && (
              // A round icon (also Файл → Імпортувати аудіо… ⌘O): the row keeps room for «Google Meet»
              <button
                type="button"
                onClick={() => openImportDialog()}
                aria-label="Імпортувати аудіо"
                title="Імпортувати аудіо (⌘O)"
                className="secondary-button flex-none ctl-36 ctl-icon"
              >
                <Upload className="w-4 h-4" aria-hidden="true" />
              </button>
            )}
            <button
              type="button"
              onClick={() => joinInApp(null)}
              title="Відкрити Google Meet (⇧⌘G)"
              aria-label="Google Meet"
              className="secondary-button ctl-36 w-9 px-0 @[760px]:w-auto @[760px]:px-[19px] flex-none"
            >
              <Video className="w-4 h-4" aria-hidden="true" />
              <span className="hidden @[760px]:inline">Google Meet</span>
            </button>
            <SourcePicker className="flex-none px-3 @[760px]:flex-initial @[760px]:px-[19px] min-w-0 max-w-[260px]" labelClassName="hidden @[760px]:block" />
            <button type="button" onClick={handleRecordingToggle} className="record-button ctl-36 flex-none">
              <span className="w-2.5 h-2.5 rounded-full bg-[#fff]" aria-hidden="true" />
              Почати запис
            </button>
          </div>
        </header>

        <form onSubmit={joinByLink} className="card flex items-center gap-2.5 py-2 pl-4 pr-2">
          <Link2 className="w-4 h-4 flex-none text-[color:var(--muted-text)]" aria-hidden="true" />
          <label htmlFor="today-meet-link" className="sr-only">
            Посилання на нараду Google Meet
          </label>
          <input
            id="today-meet-link"
            value={meetLink}
            onChange={(e) => setMeetLink(e.target.value)}
            placeholder="Посилання на нараду Google Meet"
            autoComplete="off"
            autoCorrect="off"
            autoCapitalize="off"
            spellCheck={false}
            className="flex-1 min-w-0 h-9 bg-transparent text-[13px] outline-none placeholder:text-[color:var(--muted-text)]"
          />
          <button type="submit" disabled={!meetLink.trim() || joining} className="accent-button flex-none disabled:opacity-50 ctl-28">
            <span className="@[640px]:hidden">Приєднатися</span>
            <span className="hidden @[640px]:inline">Приєднатися в Протоколі</span>
          </button>
        </form>

        {!isChecking && (!hasMicrophone || !hasSystemAudio) && (
          <PermissionWarning
            hasMicrophone={hasMicrophone}
            hasSystemAudio={hasSystemAudio}
            needsAccess={micNotAllowed || soundNotAllowed}
            onRecheck={() => {
              void lookAtAccess(true);
              void checkPermissions();
            }}
            isRechecking={isChecking}
          />
        )}

        {next && (
          <section aria-label="Наступна зустріч" className="card p-6 flex items-center justify-between gap-6 flex-wrap">
            <div className="flex items-center gap-4 min-w-0">
              <div className="w-16 h-16 rounded-[10px] bg-[var(--system-fill)] flex flex-col items-center justify-center flex-shrink-0">
                <span className="text-[11px] font-bold text-[color:var(--muted-text)]">{countdown(new Date(next.start), now).top}</span>
                <span className="text-xl font-bold leading-tight text-gray-900 tabular-nums">{countdown(new Date(next.start), now).value}</span>
              </div>
              <div className="flex flex-col gap-1 min-w-0">
                <span className="text-[13px] font-semibold text-[color:var(--muted-text)]">Наступна зустріч</span>
                <span className="text-2xl font-bold tracking-[-0.4px] text-gray-900 truncate">{next.title}</span>
                <span className="text-sm text-[color:var(--muted-text)] tabular-nums">
                  {formatTime(next.start)}
                  {next.end ? ` — ${formatTime(next.end)}` : ''}
                  {callService(next.meeting_url) ? ` · ${callService(next.meeting_url)}` : next.location ? ` · ${next.location}` : ''}
                </span>
              </div>
            </div>
            {/* A call is only joined here: the recording is offered once the call
                starts and begins only when «Почати запис» is pressed */}
            <div className="flex gap-2.5 flex-wrap">
              {next.meeting_url && isMeetUrl(next.meeting_url) ? (
                <button type="button" onClick={() => joinInApp(next.meeting_url, next.title)} className="accent-button ctl-28">
                  Приєднатися в Протоколі
                </button>
              ) : next.meeting_url ? (
                <button type="button" onClick={() => openCall(next)} className="accent-button ctl-28">
                  Відкрити дзвінок
                </button>
              ) : (
                <button type="button" onClick={() => recordEvent(next)} className="record-button ctl-28">
                  <span className="w-2 h-2 rounded-full bg-white" aria-hidden="true" />
                  Записати цю зустріч
                </button>
              )}
            </div>
          </section>
        )}

        {waiting.length > 0 && (
          <section aria-labelledby="attention-title" className="card px-5 pt-4 pb-1 flex flex-col">
            <div className="flex items-baseline justify-between gap-3 mb-1">
              <h2 id="attention-title" className="text-[15px] font-bold text-gray-900">Потребують уваги</h2>
              {waiting.length > ATTENTION_LIMIT && (
                <button type="button" onClick={() => openAttentionRecords(router)} className="text-[13px] font-semibold text-[color:var(--blue)] hover:underline">
                  Усі записи, що потребують уваги
                </button>
              )}
            </div>
            <div className="attention-list">
            {waiting.slice(0, ATTENTION_LIMIT).map(({ meeting, status }, index) => {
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
                            aria-label="Прочитано стенограми"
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
                      className={`${index === 0 ? 'accent-button' : 'secondary-button'} attention-action ctl-28`}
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

        {/* Side by side only where both cards have room (the content's width, not the window's) */}
        <div className="grid gap-4 grid-cols-1 @[760px]:grid-cols-[minmax(240px,300px)_minmax(0,1fr)]">
          <section aria-label="З календаря" className="card px-5 py-4 flex flex-col">
            <h2 className="text-[15px] font-bold text-gray-900 mb-2">З календаря</h2>
            {todayEvents.length === 0 ? (
              calendarSet ? (
                <p className="py-2 text-sm text-[color:var(--muted-text)]">Сьогодні зустрічей у календарі немає</p>
              ) : (
                <div className="flex flex-col items-start gap-2 py-2">
                  <p className="text-sm text-[color:var(--muted-text)]">Календар не підключено. Зустрічі з нього з’являться тут із кнопкою запису.</p>
                  <button type="button" onClick={() => openSettings('section=meetings')} className="secondary-button ctl-28">
                    Підключити календар
                  </button>
                </div>
              )
            ) : (
              todayEvents.map((event) => {
                const past = new Date(event.end ?? event.start).getTime() < now.getTime();
                const isNext = next?.uid === event.uid;
                return (
                  <div key={event.uid} className="flex gap-3.5 py-2.5 border-b border-[color:var(--hairline)] last:border-b-0">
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

          <section aria-label="Останні записи" className="card px-5 py-4 flex flex-col min-w-0">
            <h2 className="text-[15px] font-bold text-gray-900 mb-2">Останні записи</h2>
            {recent.length === 0 ? (
              <p className="py-2 text-sm text-[color:var(--muted-text)]">Ще немає записів</p>
            ) : (
              recent.map((meeting) => (
                <button
                  key={meeting.id}
                  type="button"
                  onClick={() => {
                    setCurrentMeeting({ id: meeting.id, title: meeting.title });
                    router.push(`/meeting-details?id=${meeting.id}`);
                  }}
                  className="grid grid-cols-[minmax(0,1fr)_auto] gap-x-3 gap-y-0.5 items-baseline py-2.5 text-left border-b border-[color:var(--hairline)] last:border-b-0 hover:opacity-80"
                >
                  {/* Title and date on the first line, the state on the second: a row
                      never runs past the card, whatever the width */}
                  <span className="text-[13px] font-semibold text-gray-900 truncate">{meeting.title}</span>
                  <span className="text-[12px] text-[color:var(--muted-text)] whitespace-nowrap">{meetingDate(meeting.createdAt, now)}</span>
                  {(() => {
                    const status = statusOf(meeting);
                    return status ? <RecordStatusLine status={status} className="col-span-2 text-[12px]" /> : null;
                  })()}
                </button>
              ))
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
