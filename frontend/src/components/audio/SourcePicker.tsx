'use client';

import { useEffect, useRef, useState } from 'react';
import { invoke } from '@/lib/settingsInvoke';
import { listen } from '@tauri-apps/api/event';
import { ChevronDown, Mic, Volume2 } from 'lucide-react';
import { toast } from '@/lib/notice';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import { Switch } from '@/components/ui/switch';
import { useConfig } from '@/contexts/ConfigContext';
import { useAudioSources } from '@/lib/audioSources';
import { LevelMeter } from './LevelMeter';
import { cn } from '@/lib/utils';

interface AudioDevice {
  name: string;
  device_type: 'Input' | 'Output';
}

const OFF = '__off__';
const DEFAULT = '__default__';

/** Device name without the " (input)" suffix the preferences store */
function displayName(value: string | null | undefined): string {
  return value ? value.replace(/\s*\(input\)$/i, '') : '';
}

/** Saves the preferred microphone the same way Settings → Запис does */
async function savePreferredMic(micDevice: string | null) {
  const prefs = await invoke<Record<string, unknown>>('get_recording_preferences');
  await invoke('set_recording_preferences', { preferences: { ...prefs, preferred_mic_device: micDevice } });
}

/** Peak of the last ~1.5 s, for the peak-hold tick */
function usePeakHold(peak: number) {
  const hold = useRef({ value: 0, at: 0 });
  const now = Date.now();
  if (peak >= hold.current.value || now - hold.current.at > 1500) {
    hold.current = { value: peak, at: now };
  }
  return hold.current.value;
}

/** Level preview of one source, only while `active` (the picker is open and not recording) */
function usePreview(active: boolean, event: string, start: () => Promise<unknown>, stop: string, key: string | null = null) {
  const [level, setLevel] = useState({ rms: 0, peak: 0 });
  useEffect(() => {
    if (!active) return;
    let stopped = false;
    const unlisten = listen<{ rms: number; peak: number }>(event, (e) => {
      if (!stopped) setLevel(e.payload);
    });
    start().catch((error) => console.warn('Level preview unavailable', event, error));
    return () => {
      stopped = true;
      setLevel({ rms: 0, peak: 0 });
      invoke(stop).catch(() => {});
      unlisten.then((fn) => fn());
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active, event, stop, key]);
  return level;
}

interface SourcePickerProps {
  /** Extra classes of the button (a narrower one in a narrow window) */
  className?: string;
  /** Locked while a recording is running */
  disabled?: boolean;
  align?: 'start' | 'center' | 'end';
  /** Classes of the microphone's name: a page hides it when there is no room
      for the whole name, so the button shows only its icons, never a scrap */
  labelClassName?: string;
}

/** «Що записувати» next to the record button: the button says in words what
    the next recording takes, the list shows a live level for each source */
export function SourcePicker({ disabled = false, align = 'end', className = '', labelClassName = '' }: SourcePickerProps) {
  const { selectedDevices, setSelectedDevices } = useConfig();
  const [sources, setSources] = useAudioSources();
  const [open, setOpen] = useState(false);
  const [inputs, setInputs] = useState<AudioDevice[]>([]);

  useEffect(() => {
    if (!open) return;
    invoke<AudioDevice[]>('get_audio_devices')
      .then((devices) => setInputs(devices.filter((d) => d.device_type === 'Input')))
      .catch((error) => console.error('Failed to list audio devices', error));
  }, [open]);

  const micDevice = selectedDevices?.micDevice ?? null;
  const previewing = open && !disabled;
  const micLevel = usePreview(
    previewing && sources.micEnabled, 'mic-preview-level',
    () => invoke('start_mic_preview', { deviceName: micDevice }), 'stop_mic_preview', micDevice,
  );
  const macLevel = usePreview(
    previewing && sources.systemEnabled, 'system-preview-level',
    () => invoke('start_system_preview'), 'stop_system_preview',
  );
  const micHold = usePeakHold(micLevel.peak);
  const macHold = usePeakHold(macLevel.peak);

  const micValue = !sources.micEnabled ? OFF : micDevice ?? DEFAULT;
  // What the next recording takes, in words; the chosen microphone is named in the list and the tooltip
  const label = sources.micEnabled && sources.systemEnabled
    ? 'Мікрофон і звук Mac'
    : sources.micEnabled ? 'Лише мікрофон' : 'Лише звук Mac';
  const micName = displayName(micDevice);
  const tooltip = `Що записувати: ${[
    sources.micEnabled && (micName ? `мікрофон (${micName})` : 'мікрофон'),
    sources.systemEnabled && 'звук Mac',
  ].filter(Boolean).join(' і ')}`;

  const change = async (next: { micEnabled: boolean; systemEnabled: boolean }) => {
    if (!next.micEnabled && !next.systemEnabled) {
      toast.error('Потрібне хоча б одне джерело звуку', {
        description: 'Увімкніть мікрофон або звук Mac.',
      });
      return;
    }
    try {
      await setSources(next);
    } catch (error) {
      toast.error('Не вдалося змінити джерела звуку');
    }
  };

  const onMicChange = async (value: string) => {
    if (value === OFF) {
      await change({ micEnabled: false, systemEnabled: sources.systemEnabled });
      return;
    }
    const device = value === DEFAULT ? null : value;
    try {
      await savePreferredMic(device);
      setSelectedDevices({ micDevice: device, systemDevice: selectedDevices?.systemDevice ?? null });
    } catch (error) {
      console.error('Failed to save microphone', error);
      toast.error('Не вдалося зберегти мікрофон');
    }
    if (!sources.micEnabled) await change({ micEnabled: true, systemEnabled: sources.systemEnabled });
  };

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <button
          type="button"
          disabled={disabled}
          className={cn('secondary-button max-w-[260px] disabled:opacity-50 ctl-36', className)}
          title={tooltip}
          aria-label={tooltip}
        >
          <span className="flex flex-none items-center gap-1" aria-hidden="true">
            {sources.micEnabled && <Mic className="w-4 h-4 flex-none" />}
            {sources.systemEnabled && <Volume2 className="w-4 h-4 flex-none" />}
          </span>
          <span className={cn('truncate', labelClassName)}>{label}</span>
          <ChevronDown className="w-4 h-4 flex-none text-[color:var(--muted-text)]" aria-hidden="true" />
        </button>
      </PopoverTrigger>
      <PopoverContent align={align} className="w-[320px] card p-4 flex flex-col gap-4">
        <h3 className="text-[13px] font-bold text-gray-900">Що записувати</h3>

        <label className="flex flex-col gap-1.5">
          <span className="text-[13px] font-semibold text-gray-900">Мікрофон</span>
          <select
            value={micValue}
            onChange={(e) => onMicChange(e.target.value)}
            className="popup-28 w-full"
          >
            <option value={DEFAULT}>За замовчуванням (системний)</option>
            {inputs.map((d) => (
              <option key={d.name} value={`${d.name} (input)`}>
                {d.name}
              </option>
            ))}
            <option value={OFF}>Вимкнено</option>
          </select>
          {sources.micEnabled && (
            <div className="flex flex-col gap-1 pt-1">
              <LevelMeter rms={micLevel.rms} peakHold={micHold} label="Рівень мікрофона" />
              <span className="text-[12px] text-[color:var(--muted-text)]">
                Скажіть щось: смужка показує, що мікрофон вас чує.
              </span>
            </div>
          )}
        </label>

        <div className="flex flex-col gap-1.5">
          <div className="flex items-start justify-between gap-3">
            <div className="flex flex-col gap-0.5">
              <span className="text-[13px] font-semibold text-gray-900">Звук Mac</span>
              <span className="text-[12px] text-[color:var(--muted-text)]">
                Голоси співрозмовників у Zoom, Meet, Teams і все, що звучить на Mac
              </span>
            </div>
            <Switch
              checked={sources.systemEnabled}
              onCheckedChange={(checked) => change({ micEnabled: sources.micEnabled, systemEnabled: checked })}
              aria-label="Записувати звук Mac"
            />
          </div>
          {sources.systemEnabled && (
            <div className="flex flex-col gap-1 pt-1">
              <LevelMeter rms={macLevel.rms} peakHold={macHold} label="Рівень звуку Mac" />
              <span className="text-[12px] text-[color:var(--muted-text)]">
                Увімкніть будь-яке відео: смужка покаже, що звук Mac чути.
              </span>
            </div>
          )}
        </div>
      </PopoverContent>
    </Popover>
  );
}
