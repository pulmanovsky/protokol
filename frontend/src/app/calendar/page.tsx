'use client';

import { useCallback, useEffect, useMemo, useState } from 'react';
import { PageHeader } from '@/components/PageHeader';
import Link from 'next/link';
import { openSettings } from '@/lib/settingsWindow';
import { invoke } from '@tauri-apps/api/core';
import { RefreshCw } from 'lucide-react';
import { toast } from '@/lib/notice';
import { useSidebar } from '@/components/Sidebar/SidebarProvider';
import { CalendarEvent, PENDING_MEETING_TITLE_KEY, formatTime } from '@/components/CalendarReminder';
import { isMeetUrl, openCallLink, watchCalendarEnd } from '@/lib/meet';

interface CalendarStatus {
  settings: { enabled: boolean; ics_url: string | null };
  has_imported_file: boolean;
  last_refresh_at: string | null;
  last_error: string | null;
  upcoming: CalendarEvent[];
}

const DAYS_SHOWN = 3;

function dayKey(d: Date): string {
  return `${d.getFullYear()}-${d.getMonth()}-${d.getDate()}`;
}

function dayTitle(offset: number, date: Date): string {
  const label = date.toLocaleDateString('uk-UA', { weekday: 'long', day: 'numeric', month: 'long' });
  if (offset === 0) return `Сьогодні, ${label}`;
  if (offset === 1) return `Завтра, ${label}`;
  return label.charAt(0).toUpperCase() + label.slice(1);
}

/** The days shown, as the page's line: «15–17 грудня», «30 грудня – 1 січня» */
function daysRange(first: Date, last: Date): string {
  const long = (d: Date) => d.toLocaleDateString('uk-UA', { day: 'numeric', month: 'long' });
  if (first.getMonth() === last.getMonth()) return `${first.getDate()}–${long(last)}`;
  return `${long(first)} – ${long(last)}`;
}

function serviceName(url: string | null): string | null {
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

export default function CalendarPage() {
  const { handleRecordingToggle } = useSidebar();
  const [status, setStatus] = useState<CalendarStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [now, setNow] = useState(() => new Date());

  useEffect(() => {
    const read = () =>
      invoke<CalendarStatus>('api_calendar_status')
        .then(setStatus)
        .catch((error) => console.error('Failed to load calendar', error));
    void read();
    // What the background reading brought since (no network here)
    const timer = setInterval(() => {
      setNow(new Date());
      void read();
    }, 30_000);
    return () => clearInterval(timer);
  }, []);

  const refresh = useCallback(async () => {
    setBusy(true);
    try {
      setStatus(await invoke<CalendarStatus>('api_calendar_refresh'));
    } catch (error) {
      toast.error('Не вдалося оновити календар', { description: String(error) });
    } finally {
      setBusy(false);
    }
  }, []);

  const configured = !!status && (!!status.settings?.ics_url || status.has_imported_file);

  const days = useMemo(() => {
    const events = status?.upcoming ?? [];
    return Array.from({ length: DAYS_SHOWN }, (_, offset) => {
      const date = new Date(now);
      date.setDate(now.getDate() + offset);
      const key = dayKey(date);
      return {
        offset,
        date,
        events: events
          .filter((e) => dayKey(new Date(e.start)) === key)
          .sort((a, b) => a.start.localeCompare(b.start)),
      };
    });
  }, [status, now]);

  // A meeting without a call link (in the room): recorded by this press; once
  // its time is over, the offer to end the recording appears
  const record = (event: CalendarEvent) => {
    sessionStorage.setItem(PENDING_MEETING_TITLE_KEY, event.title);
    handleRecordingToggle();
    watchCalendarEnd(event.title, event.end);
  };

  // A call is only joined: Google Meet in Protokol's window, others in their
  // own app; the recording is offered then and starts only when pressed
  const join = (event: CalendarEvent) => {
    openCallLink(event.meeting_url!, event.title, event.end).catch((error) => toast.error(`${error}`));
  };

  return (
    <div className="@container h-full min-w-0 flex flex-col">
      <PageHeader title="Календар" subtitle={daysRange(days[0].date, days[days.length - 1].date)} />
      <div className="flex-1 min-h-0 overflow-y-auto custom-scrollbar">
      <div className="page-pad under-toolbar flex flex-col gap-2.5">
        {/* The calendar's own buttons over its cards, in the columns of the
            buttons (16 inside the cards' edge): the top row is the same on
            every page */}
        {configured && (
          <div className="flex items-center justify-end gap-2.5 pr-4">
            <button type="button" onClick={() => openSettings('section=meetings')} className="secondary-button ctl-36 btn-224">
              Налаштувати календар
            </button>
            <button type="button" onClick={refresh} disabled={busy} className="secondary-button disabled:opacity-50 ctl-36 btn-224">
              <RefreshCw className={`w-4 h-4 ${busy ? 'animate-spin' : ''}`} />
              Оновити
            </button>
          </div>
        )}

        {status && !configured ? (
          <section className="card px-6 py-12 flex flex-col items-center gap-3 text-center">
            <h2 className="text-lg font-bold text-gray-900">Календар не підключено</h2>
            <p className="text-sm text-[color:var(--muted-text)] max-w-md">
              Додайте посилання на календар (iCal) або файл .ics, і тут з’являться ваші зустрічі з кнопкою, щоб приєднатися до дзвінка або записати.
            </p>
            <button type="button" onClick={() => openSettings('section=meetings')} className="accent-button mt-2 ctl-36 btn-224">
              Налаштувати календар
            </button>
          </section>
        ) : (
          days.map(({ offset, date, events }) => (
            // Each day its own card with its name inside, as the cards of «Сьогодні»
            <section key={offset} aria-label={dayTitle(offset, date)} className={`card pt-4 pb-1.5 ${offset > 0 ? 'cal-later' : ''}`}>
              <h2 className="px-4 pb-1 text-[13px] font-bold text-gray-900">{dayTitle(offset, date)}</h2>
              <div>
                {events.length === 0 ? (
                  <p className="px-4 py-3 text-sm text-[color:var(--muted-text)]">Зустрічей немає</p>
                ) : (
                  <ul>
                    {events.map((event) => {
                      const past = new Date(event.end ?? event.start).getTime() < now.getTime();
                      const service = serviceName(event.meeting_url) ?? event.location;
                      return (
                        <li key={event.uid} className="cal-row grid grid-cols-[96px_minmax(0,1fr)_auto] gap-4 items-center mx-4 min-h-14 py-2.5 border-b border-[color:var(--hairline)] last:border-b-0">
                          <span className={`text-sm tabular-nums ${past ? 'text-[color:var(--muted-text)]' : 'font-semibold text-gray-900'}`}>
                            {formatTime(event.start)}
                            {event.end ? `–${formatTime(event.end)}` : ''}
                          </span>
                          <span className="flex flex-col min-w-0">
                            <span className={`text-[13px] truncate ${past ? 'text-[color:var(--muted-text)]' : 'font-semibold text-gray-900'}`}>{event.title}</span>
                            {service && <span className="text-[13px] text-[color:var(--muted-text)] truncate">{service}</span>}
                          </span>
                          {past ? (
                            <span className="text-[13px] text-[color:var(--muted-text)]">Минула</span>
                          ) : event.meeting_url ? (
                            <button type="button" onClick={() => join(event)} className="secondary-button ctl-36 btn-224">
                              {isMeetUrl(event.meeting_url) ? 'Приєднатися в Протоколі' : 'Відкрити дзвінок'}
                            </button>
                          ) : (
                            // On the days after today: in the row under the pointer or with the keyboard's focus
                            <button type="button" onClick={() => record(event)} className="secondary-button ctl-36 btn-224 cal-record">
                              <span className="w-2 h-2 rounded-full record-dot" aria-hidden="true" />
                              Записати
                            </button>
                          )}
                        </li>
                      );
                    })}
                  </ul>
                )}
              </div>
            </section>
          ))
        )}
      </div>
      </div>
    </div>
  );
}
