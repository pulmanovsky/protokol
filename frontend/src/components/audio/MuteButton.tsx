'use client';

import { Mic, MicOff } from 'lucide-react';

interface MuteButtonProps {
  muted: boolean;
  onToggle: () => void;
  disabled?: boolean;
  /** Listen for Cmd+Shift+M (only one button on screen should do this) */
  withShortcut?: boolean;
  compact?: boolean;
  /** Classes of the text: a page hides it in a narrow window (icon only) */
  labelClassName?: string;
  /** Extra classes for the button itself (e.g. a round icon in a narrow window) */
  className?: string;
}

/** In-app microphone mute: the stream stays open, our pipeline writes silence */
export function MuteButton({ muted, onToggle, disabled = false, withShortcut = false, compact = false, labelClassName = '', className = '' }: MuteButtonProps) {
  // ⇧⌘M is the menu bar's «Запис → Вимкнути або увімкнути мікрофон» (a key handler here would toggle twice)
  void withShortcut;

  const label = muted ? 'Увімкнути мікрофон' : 'Вимкнути мікрофон';
  return (
    <button
      type="button"
      onClick={onToggle}
      disabled={disabled}
      aria-pressed={muted}
      aria-label={`${label} (⇧⌘M)`}
      title={`${label} (⇧⌘M)`}
      className={`inline-flex items-center justify-center transition-colors disabled:opacity-50 ${
        compact ? 'ctl-28' : 'ctl-36'
      } ${
        muted
          ? 'bg-[rgba(229,53,43,0.14)] text-[#B3261E] dark:text-[#FF8A80]'
          : 'secondary-button'
      } ${className}`}
    >
      {muted ? <MicOff className="w-4 h-4" /> : <Mic className="w-4 h-4" />}
      <span className={labelClassName}>{muted ? 'Мікрофон вимкнено' : compact ? 'Мікрофон' : 'Вимкнути мікрофон'}</span>
    </button>
  );
}
