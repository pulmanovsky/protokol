'use client';

import { useEffect, useMemo, useState } from 'react';
import { useRouter } from 'next/navigation';
import { MoreHorizontal, Pencil, SearchIcon, Trash2, Upload, X } from 'lucide-react';
import { useSidebar, type CurrentMeeting } from '@/components/Sidebar/SidebarProvider';
import { useConfig } from '@/contexts/ConfigContext';
import { useImportDialog } from '@/contexts/ImportDialogContext';
import { formatTime } from '@/components/CalendarReminder';
import { RENAME_MEETING_EVENT, DELETE_MEETING_EVENT, RECORDS_FILTER_EVENT } from '@/lib/meetingEvents';
import { SourcePicker } from '@/components/audio/SourcePicker';
import { popupNativeMenu } from '@/lib/nativeMenu';
import { recordStatus, refreshRecordStates, useRecordStates, withApproval } from '@/lib/recordState';
import { RecordStatusChip } from '@/components/RecordStatus';

type Filter = 'all' | 'attention' | 'approved';

const FILTERS: { value: Filter; label: string }[] = [
  { value: 'all', label: 'Усі' },
  { value: 'attention', label: 'Потребують уваги' },
  { value: 'approved', label: 'Затверджені' },
];

const GROUPS = ['Сьогодні', 'Цього тижня', 'Раніше'] as const;

function startOfDay(d: Date): Date {
  const c = new Date(d);
  c.setHours(0, 0, 0, 0);
  return c;
}

function groupOf(iso: string | undefined, now: Date): (typeof GROUPS)[number] {
  if (!iso) return 'Раніше';
  const date = new Date(iso);
  const today = startOfDay(now);
  if (date >= today) return 'Сьогодні';
  // Week starts on Monday
  const weekStart = new Date(today);
  weekStart.setDate(today.getDate() - ((today.getDay() + 6) % 7));
  return date >= weekStart ? 'Цього тижня' : 'Раніше';
}

function formatWhen(iso: string | undefined, now: Date): string {
  if (!iso) return '';
  const date = new Date(iso);
  const sameYear = date.getFullYear() === now.getFullYear();
  const day = date.toLocaleDateString('uk-UA', sameYear ? { day: 'numeric', month: 'long' } : { day: 'numeric', month: 'long', year: 'numeric' });
  return `${day}, ${formatTime(iso)}`;
}

function formatDuration(seconds?: number | null): string {
  if (!seconds || seconds <= 0) return '';
  const minutes = Math.max(1, Math.round(seconds / 60));
  return minutes >= 60 ? `${Math.floor(minutes / 60)} год ${minutes % 60} хв` : `${minutes} хв`;
}

interface MenuState {
  meeting: CurrentMeeting;
  x: number;
  y: number;
}

export default function ProtocolsPage() {
  const router = useRouter();
  const { meetings, setCurrentMeeting, handleRecordingToggle } = useSidebar();
  const { betaFeatures } = useConfig();
  const { openImportDialog } = useImportDialog();
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState<Filter>('all');
  const [menu, setMenu] = useState<MenuState | null>(null);
  const now = useMemo(() => new Date(), []);
  // «Усі записи, що потребують уваги» on «Сьогодні» and «Ще N записи» in the sidebar open the list filtered;
  // the event covers the case when this page is already open
  useEffect(() => {
    if (new URLSearchParams(window.location.search).get('filter') === 'attention') setFilter('attention');
    const onFilter = (e: Event) => {
      if ((e as CustomEvent).detail !== 'attention') return;
      setQuery('');
      setFilter('attention');
    };
    window.addEventListener(RECORDS_FILTER_EVENT, onFilter);
    return () => window.removeEventListener(RECORDS_FILTER_EVENT, onFilter);
  }, []);
  const { states: recordStates, progress: docProgress } = useRecordStates();
  useEffect(() => refreshRecordStates(), []);
  const statusOf = (m: CurrentMeeting) => recordStatus(m.id, withApproval(recordStates[m.id], m.status), docProgress);
  const waitingCount = meetings.filter((m) => statusOf(m)?.needsAttention).length;

  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(null);
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && close();
    window.addEventListener('click', close);
    window.addEventListener('keydown', onKey);
    window.addEventListener('resize', close);
    return () => {
      window.removeEventListener('click', close);
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('resize', close);
    };
  }, [menu]);

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    return meetings
      .filter((m) => (filter === 'all' ? true : filter === 'approved' ? m.status === 'approved' : !!statusOf(m)?.needsAttention))
      .filter((m) => !q || m.title.toLowerCase().includes(q))
      .sort((a, b) => (b.createdAt ?? '').localeCompare(a.createdAt ?? ''));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [meetings, query, filter, recordStates, docProgress]);

  const grouped = useMemo(
    () => GROUPS.map((group) => ({ group, items: visible.filter((m) => groupOf(m.createdAt, now) === group) })).filter((g) => g.items.length > 0),
    [visible, now],
  );

  const open = (m: CurrentMeeting) => {
    setCurrentMeeting({ id: m.id, title: m.title });
    router.push(`/meeting-details?id=${m.id}`);
  };

  const openMenu = (m: CurrentMeeting, x: number, y: number) => setMenu({ meeting: m, x, y });

  return (
    // Narrower than 640 px: «Імпортувати аудіо» as an icon and the sources
    // button shorter, so the buttons stay in one row
    <div className="@container h-full overflow-y-auto custom-scrollbar">
      <div className="page-pad flex flex-col gap-6">
        <header data-tauri-drag-region data-notice-anchor className="flex items-center justify-between gap-4">
          {/* The buttons keep their size; in a narrow window the count line breaks
              after its comma into two whole lines rather than losing a number */}
          <div className="flex min-w-0 flex-[0_1_auto] flex-col gap-0.5">
            <h1 data-tauri-drag-region className="text-[26px] font-bold tracking-[-0.4px] text-gray-900 whitespace-nowrap">Записи</h1>
            <span data-tauri-drag-region className="text-sm text-[color:var(--muted-text)]">
              <span className="whitespace-nowrap">{countLabel(meetings.length)}</span>
              {waitingCount > 0 && (
                <>
                  {', '}
                  <span className="whitespace-nowrap">уваги потребують {waitingCount}</span>
                </>
              )}
            </span>
          </div>
          <div className="ml-auto flex flex-none items-center justify-end gap-2">
            {betaFeatures.importAndRetranscribe && (
              <button
                type="button"
                onClick={() => openImportDialog()}
                title="Імпортувати аудіо (⌘O)"
                aria-label="Імпортувати аудіо"
                className="secondary-button ctl-36 ctl-icon flex-none"
              >
                {/* An icon as on «Сьогодні» (also Файл → Імпортувати аудіо… ⌘O) */}
                <Upload className="w-4 h-4" />
              </button>
            )}
            <SourcePicker className="flex-none px-3 @[760px]:flex-initial @[760px]:px-[19px] min-w-0 max-w-[260px]" labelClassName="hidden @[760px]:block" />
            <button type="button" onClick={handleRecordingToggle} className="record-button ctl-36 flex-none">
              <span className="w-2.5 h-2.5 rounded-full bg-[#fff]" aria-hidden="true" />
              Почати запис
            </button>
          </div>
        </header>

        {meetings.length === 0 ? (
          <section className="card px-6 py-12 flex flex-col items-center gap-3 text-center">
            <h2 className="text-lg font-bold text-gray-900">Ще немає записів</h2>
            <p className="text-sm text-[color:var(--muted-text)] max-w-sm">Почніть запис або імпортуйте аудіофайл (можна просто перетягнути його у вікно), і тут з’явиться стенограма з розрізненими спікерами.</p>
            <button type="button" onClick={handleRecordingToggle} className="record-button mt-2 ctl-36">
              <span className="w-2.5 h-2.5 rounded-full bg-[#fff]" aria-hidden="true" />
              Почати запис
            </button>
          </section>
        ) : (
          <>
            {/* One row at every width: the search field on the left gives way, the
                filter keeps its size on the right edge, under «Почати запис», and
                moves with it when the window changes width */}
            <div className="flex items-center justify-between gap-3">
              <label className="sidebar-search flex flex-1 min-w-[120px] max-w-[360px] items-center gap-2 h-7 px-2.5">
                <SearchIcon className="w-3.5 h-3.5 text-[color:var(--muted-text)] flex-shrink-0" />
                <input
                  type="search"
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  placeholder="Пошук за назвою"
                  aria-label="Пошук за назвою"
                  autoComplete="off"
                  autoCorrect="off"
                  autoCapitalize="off"
                  spellCheck={false}
                  className="flex-1 min-w-0 bg-transparent text-[13px] outline-none placeholder:text-[color:var(--muted-text)]"
                />
                {query && (
                  <button type="button" onClick={() => setQuery('')} aria-label="Очистити пошук" className="text-[color:var(--muted-text)] hover:text-gray-900">
                    <X className="w-4 h-4" />
                  </button>
                )}
              </label>
              <div role="radiogroup" aria-label="Фільтр за статусом" className="segmented flex flex-none gap-0.5">
                {FILTERS.map((f) => (
                  <button
                    key={f.value}
                    type="button"
                    role="radio"
                    aria-checked={filter === f.value}
                    data-active={filter === f.value}
                    onClick={() => setFilter(f.value)}
                    className="segmented-item h-6 px-3 text-[13px]"
                  >
                    {f.label}
                  </button>
                ))}
              </div>
            </div>

            {/* One row layout at every width, so nothing jumps when the window or
                the sidebar changes size: the title and, under it, the date and
                length (and the note of a document being made) take what is left;
                the status keeps its size on the right */}
            <section aria-label="Список записів" className="card py-2">
              {grouped.length === 0 && (
                <p className="px-6 py-6 text-sm text-[color:var(--muted-text)]">
                  {filter === 'attention' && !query.trim() ? 'Записів, що потребують уваги, немає' : 'Нічого не знайдено'}
                </p>
              )}
              {grouped.map(({ group, items }) => (
                <div key={group}>
                  <h2 className="px-6 pt-3 pb-1 text-xs font-semibold text-[color:var(--muted-text)]">{group}</h2>
                  <ul>
                    {items.map((m) => (
                      <li key={m.id} className="group relative px-2">
                        <button
                          type="button"
                          onClick={() => open(m)}
                          onContextMenu={(e) => {
                            e.preventDefault();
                            const x = e.clientX;
                            const y = e.clientY;
                            void popupNativeMenu([
                              { text: 'Відкрити', action: () => open(m) },
                              'separator',
                              { text: 'Перейменувати…', action: () => window.dispatchEvent(new CustomEvent(RENAME_MEETING_EVENT, { detail: { id: m.id, title: m.title } })) },
                              { text: 'Видалити…', action: () => window.dispatchEvent(new CustomEvent(DELETE_MEETING_EVENT, { detail: { id: m.id } })) },
                            ]).then((shown) => {
                              if (!shown) openMenu(m, x, y);
                            });
                          }}
                          className="w-full h-14 grid grid-cols-[minmax(0,1fr)_auto_32px] gap-4 items-center px-4 rounded-[10px] text-left hover:bg-[var(--hover)]"
                        >
                          {(() => {
                            const status = statusOf(m);
                            const when = formatWhen(m.createdAt, now);
                            const length = formatDuration(m.durationSeconds);
                            const whenAndLength = [when, length].filter((t) => t && t !== '—').join(' · ');
                            return (
                              <>
                                <span className="flex flex-col min-w-0">
                                  <span className="text-[13px] font-semibold text-gray-900 truncate">{m.title}</span>
                                  <span className="text-[12px] text-[color:var(--muted-text)] truncate">{[whenAndLength, status?.note].filter(Boolean).join(' · ')}</span>
                                </span>
                                <span className="inline-flex justify-self-end">{status ? <RecordStatusChip status={status} /> : null}</span>
                                <span aria-hidden="true" />
                              </>
                            );
                          })()}
                        </button>
                        <button
                          type="button"
                          onClick={(e) => {
                            e.stopPropagation();
                            const rect = e.currentTarget.getBoundingClientRect();
                            openMenu(m, rect.right - 180, rect.bottom + 4);
                          }}
                          className="icon-btn-sm absolute right-4 top-1/2 -translate-y-1/2"
                          aria-label={`Дії з «${m.title}»`}
                          aria-haspopup="menu"
                        >
                          <MoreHorizontal className="w-4 h-4" />
                        </button>
                      </li>
                    ))}
                  </ul>
                </div>
              ))}
            </section>
          </>
        )}
      </div>

      {menu && (
        <div
          role="menu"
          aria-label="Дії із записом"
          className="glass-dialog fixed z-50 w-[180px] p-1.5 rounded-[10px]"
          style={{ left: Math.min(menu.x, window.innerWidth - 196), top: Math.min(menu.y, window.innerHeight - 100) }}
          onClick={(e) => e.stopPropagation()}
        >
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              window.dispatchEvent(new CustomEvent(RENAME_MEETING_EVENT, { detail: { id: menu.meeting.id, title: menu.meeting.title } }));
              setMenu(null);
            }}
            className="nav-row h-8 px-2.5 gap-2 text-[13px]"
          >
            <Pencil className="w-4 h-4" />
            Перейменувати
          </button>
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              window.dispatchEvent(new CustomEvent(DELETE_MEETING_EVENT, { detail: { id: menu.meeting.id } }));
              setMenu(null);
            }}
            className="nav-row h-8 px-2.5 gap-2 text-[13px] !text-[#E5352B]"
          >
            <Trash2 className="w-4 h-4" />
            Видалити
          </button>
        </div>
      )}
    </div>
  );
}

function countLabel(n: number): string {
  if (n === 0) return 'Ще немає записів';
  const mod10 = n % 10;
  const mod100 = n % 100;
  const word = mod10 === 1 && mod100 !== 11 ? 'запис' : mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14) ? 'записи' : 'записів';
  return `${n} ${word}`;
}
