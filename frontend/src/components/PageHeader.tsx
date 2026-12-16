'use client';

import { useEffect, type ReactNode } from 'react';
import { useRouter } from 'next/navigation';
import { ChevronRight, PanelLeft, Pause, Upload, Video } from 'lucide-react';
import { useSidebar } from '@/components/Sidebar/SidebarProvider';
import { useConfig } from '@/contexts/ConfigContext';
import { useImportDialog } from '@/contexts/ImportDialogContext';
import { useRecordingState } from '@/contexts/RecordingStateContext';
import { SourcePicker } from '@/components/audio/SourcePicker';
import { clockText, useRecordingClock } from '@/lib/recordingClock';
import { openMeet } from '@/lib/meet';
import { toast } from '@/lib/notice';

/**
 * The top row of a page, in the row of the window buttons, as in Mail, Notes
 * and Finder on macOS 27: the page's name with its line beside it on the
 * left, the actions on the right (globals.css .page-toolbar: 76 pt, the
 * controls on the window buttons' line). It never scrolls, and looks and
 * sits the same on every page, so switching pages changes only the words
 * and what is under it. A page's own controls go into its content.
 */
export function PageHeader({ title, subtitle, actions }: { title: ReactNode; subtitle?: ReactNode; actions?: ReactNode }) {
  return (
    <header data-tauri-drag-region data-notice-anchor className="page-toolbar">
      <CollapsedSidebarToggle />
      <div data-tauri-drag-region className="page-toolbar-title">
        <h1 data-tauri-drag-region>{title}</h1>
        {subtitle && <p data-tauri-drag-region>{subtitle}</p>}
      </div>
      <div className="page-toolbar-actions">{actions ?? <HeaderActions />}</div>
    </header>
  );
}

/** With the sidebar narrowed to its icons, its toggle is the first thing in
 *  the top row, right of the window buttons, where Mail puts it when its
 *  sidebar is hidden: open or narrow, the toggle stays on the line of the
 *  window buttons (a 36 glass circle) and only moves along it */
export function CollapsedSidebarToggle() {
  const { isCollapsed, toggleCollapse } = useSidebar();
  if (!isCollapsed) return null;
  return (
    <button type="button" onClick={toggleCollapse} className="no-drag bar-toggle bar-glass" aria-label="Розгорнути бічну панель" title="Розгорнути бічну панель">
      <PanelLeft className="w-4 h-4" strokeWidth={1.5} />
    </button>
  );
}

/** While a recording runs there is no second start: in the place of «Почати
 *  запис» the running recording with its time, the one sign of it on every
 *  page (the sidebar shows none); a click opens it */
export function OpenRecordingButton({ className = '' }: { className?: string }) {
  const router = useRouter();
  const { isRecording, isPaused, activeDuration } = useRecordingState();
  const [seconds, setSeconds] = useRecordingClock(isRecording && !isPaused, isRecording ? activeDuration : null);
  useEffect(() => {
    // No count from the core (the stop has begun): the time stays as it is
    if (!isRecording) setSeconds(0);
    else if (activeDuration != null) setSeconds(activeDuration);
  }, [activeDuration, isRecording]); // eslint-disable-line react-hooks/exhaustive-deps
  return (
    <button type="button" onClick={() => router.push('/')} title="Відкрити запис" className={`rec-open-button ctl-36 ${className}`}>
      {isPaused
        ? <Pause className="w-2.5 h-2.5 flex-none fill-current text-[color:var(--muted-text)]" aria-hidden="true" />
        : <span className="sidebar-rec-dot" aria-hidden="true" />}
      {isPaused ? 'Запис на паузі' : 'Іде запис'}
      <span className="tabular-nums font-semibold">{clockText(seconds)}</span>
      <ChevronRight className="w-4 h-4 flex-none text-[color:var(--muted-text)]" aria-hidden="true" />
    </button>
  );
}

/** «Почати запис», red, with the white dot; one look wherever a start is offered */
export function StartRecordingButton({ className = '' }: { className?: string }) {
  const { handleRecordingToggle } = useSidebar();
  return (
    <button type="button" onClick={handleRecordingToggle} className={`record-button ctl-36 ${className}`}>
      <span className="w-2.5 h-2.5 rounded-full bg-[#fff]" aria-hidden="true" />
      Почати запис
    </button>
  );
}

/**
 * The same actions on every page, in the same order: Google Meet and import
 * (36 circles; also ⇧⌘G and Файл → Імпортувати аудіо… ⌘O), what to record
 * and «Почати запис» (224 each); while a recording runs, the recording
 * instead of the last two. Where the page is narrower than 760 pt the
 * sources button shows only its icons.
 */
export function HeaderActions() {
  const { betaFeatures } = useConfig();
  const { openImportDialog } = useImportDialog();
  const { isRecording } = useRecordingState();
  return (
    <>
      {/* Google Meet without a link: its start screen in Protokol's window
          (a link to paste, a new meeting, today's calendar) */}
      <button
        type="button"
        onClick={() => openMeet(null).catch((error) => toast.error(`${error}`))}
        aria-label="Google Meet"
        title="Відкрити Google Meet (⇧⌘G)"
        className="secondary-button ctl-36 ctl-icon flex-none"
      >
        <Video className="w-4 h-4" aria-hidden="true" />
      </button>
      {betaFeatures.importAndRetranscribe && (
        <button
          type="button"
          onClick={() => openImportDialog()}
          aria-label="Імпортувати аудіо"
          title="Імпортувати аудіо (⌘O)"
          className="secondary-button ctl-36 ctl-icon flex-none"
        >
          <Upload className="w-4 h-4" aria-hidden="true" />
        </button>
      )}
      {isRecording ? (
        <OpenRecordingButton className="flex-none btn-224" />
      ) : (
        <>
          <SourcePicker className="flex-none px-3 @[760px]:px-[19px] min-w-0 max-w-[260px] btn-224" labelClassName="hidden @[760px]:block" />
          <StartRecordingButton className="flex-none btn-224" />
        </>
      )}
    </>
  );
}
