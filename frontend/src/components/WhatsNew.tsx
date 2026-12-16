'use client';

import { useEffect, useRef, useState, type ComponentType } from 'react';
import { getVersion } from '@tauri-apps/api/app';
import { AudioLines, FileText, Flag, Lock, Mic, Send, Settings2, Shield, Sparkles, Users, type LucideIcon, BarChart3, Video } from 'lucide-react';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog';
import { useRecordingState } from '@/contexts/RecordingStateContext';
import { CitadelMark } from '@/components/MeetingDetails/CitadelSendSheet';
import { OPEN_EVENT, RELEASES, markSeen, releaseDate, releasesToShow, seenVersion, type WhatsNewIcon, type WhatsNewRelease } from '@/lib/whatsNew';

const ICONS: Record<WhatsNewIcon, LucideIcon | ComponentType<{ className?: string }>> = {
  speakers: Users,
  document: FileText,
  mic: Mic,
  settings: Settings2,
  privacy: Shield,
  news: Sparkles,
  report: AudioLines,
  flag: Flag,
  server: Send,
  lock: Lock,
  citadel: CitadelMark,
  chart: BarChart3,
  video: Video,
};

/** A little after launch, so the window is drawn first; then again while another window is in the way */
const FIRST_LOOK_MS = 2500;
const LOOK_AGAIN_MS = 2000;
/** From the menu: the latest versions, not the whole history */
const FROM_MENU = 5;

/**
 * Spacing by nearness: a title and its text are 3px apart, items 18px, versions
 * 28px, so what belongs together reads as one. The text column is about 60
 * characters wide.
 */
function Release({ release, head }: { release: WhatsNewRelease; head: boolean }) {
  return (
    <section className="flex flex-col gap-4">
      {head && (
        <h3 className="text-[13px] font-semibold text-[color:var(--muted-text)]">
          Версія {release.version} · {releaseDate(release.date)}
        </h3>
      )}
      <ul className="flex flex-col gap-[18px]">
        {release.items.map((item) => {
          const Icon = ICONS[item.icon];
          return (
            <li key={item.title} className="flex items-start gap-3.5">
              <span className="flex size-9 flex-none items-center justify-center rounded-[10px] bg-[color-mix(in_srgb,var(--blue)_14%,transparent)] text-[color:var(--blue)]">
                <Icon className={item.icon === 'citadel' ? 'h-4 w-4' : 'h-[18px] w-[18px]'} />
              </span>
              <span className="min-w-0">
                <span className="block text-[13px] font-semibold leading-[1.3] text-gray-900">{item.title}</span>
                <span className="mt-[3px] block text-[13px] leading-[1.45] text-[color:var(--muted-text)]">{item.text}</span>
              </span>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

/**
 * «Що нового»: shown once on the first start after an update (never over a
 * recording or another window of the app), and from Довідка → «Що нового».
 * The texts come with the app (lib/whatsNew.ts), nothing is asked from the
 * network.
 */
/** `byItself`: opens after an update without being asked (the main window only) */
export function WhatsNew({ byItself = true }: { byItself?: boolean } = {}) {
  const { isRecording } = useRecordingState();
  const [version, setVersion] = useState('');
  const [releases, setReleases] = useState<WhatsNewRelease[]>([]);
  const [open, setOpen] = useState(false);
  const recording = useRef(isRecording);
  recording.current = isRecording;

  useEffect(() => {
    getVersion()
      .then(setVersion)
      .catch(() => {});
  }, []);

  // After an update, by itself
  useEffect(() => {
    if (!version || !byItself) return;
    const fresh = releasesToShow(version, seenVersion());
    if (fresh.length === 0) {
      // A version without an entry, or nothing new: not asked again
      markSeen(version);
      return;
    }
    let timer = 0;
    const look = () => {
      // The access and install windows, a question about a call: those first
      const busy = recording.current || document.querySelector('[role="dialog"], [role="alertdialog"]') !== null;
      if (busy) {
        timer = window.setTimeout(look, LOOK_AGAIN_MS);
        return;
      }
      setReleases(fresh);
      setOpen(true);
    };
    timer = window.setTimeout(look, FIRST_LOOK_MS);
    return () => window.clearTimeout(timer);
  }, [version, byItself]);

  // Довідка → «Що нового»
  useEffect(() => {
    const show = () => {
      setReleases(RELEASES.slice(0, FROM_MENU));
      setOpen(true);
    };
    window.addEventListener(OPEN_EVENT, show);
    return () => window.removeEventListener(OPEN_EVENT, show);
  }, []);

  const close = (next: boolean) => {
    setOpen(next);
    if (!next && version) markSeen(version);
  };

  // Return closes the window, as the default button of a macOS sheet does
  useEffect(() => {
    if (!open) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Enter' || event.defaultPrevented) return;
      const on = document.activeElement;
      // A focused button or link takes Return itself
      if (on instanceof HTMLElement && on.closest('button, a, input, textarea, select')) return;
      close(false);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [open, version]);

  if (releases.length === 0) return null;
  const single = releases.length === 1;

  return (
    <Dialog open={open} onOpenChange={close}>
      {/* No button is ringed when the window appears by itself; Return closes it */}
      <DialogContent
        className="flex max-h-[min(760px,calc(100vh-32px))] max-w-[520px] flex-col gap-0 p-0"
        onOpenAutoFocus={(event) => event.preventDefault()}
      >
        <header className="flex-none px-8 pb-4 pt-8">
          <DialogTitle className="pr-6 text-[22px] font-bold leading-[1.2] tracking-[-0.3px] text-gray-900">Що нового в Протоколі</DialogTitle>
          <DialogDescription className="mt-1 text-[13px] leading-[1.45] text-[color:var(--muted-text)]">
            {single ? `Версія ${releases[0].version} · ${releaseDate(releases[0].date)}` : 'Зміни в останніх версіях'}
          </DialogDescription>
        </header>
        <div className="scroll-fade custom-scrollbar flex min-h-0 flex-1 flex-col gap-7 overflow-y-auto px-8 pb-5">
          {releases.map((r) => (
            <Release key={r.version} release={r} head={!single} />
          ))}
        </div>
        <footer className="flex flex-none justify-end px-8 pb-6 pt-1">
          <button type="button" className="sheet-btn sheet-btn-blue min-w-[124px]" onClick={() => close(false)}>
            Продовжити
          </button>
        </footer>
      </DialogContent>
    </Dialog>
  );
}
