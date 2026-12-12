import React, { useState, useEffect } from 'react';
import { invoke } from '@/lib/settingsInvoke';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { SettingsRow } from '@/components/settings/SettingsGroup';

export interface AudioDevice {
  name: string;
  device_type: 'Input' | 'Output';
}

export interface SelectedDevices {
  micDevice: string | null;
  systemDevice: string | null;
}

/** The input and output macOS uses now */
interface CurrentDevices {
  input: string | null;
  output: string | null;
}

interface DeviceSelectionProps {
  selectedDevices: SelectedDevices;
  onDeviceChange: (devices: SelectedDevices) => void;
  disabled?: boolean;
}

const bare = (value: string) => value.replace(/ \((input|output)\)$/, '');

/**
 * Two rows of a settings group: the microphone and the device whose sound is
 * recorded as the computer's sound. «Як у macOS» follows the device macOS
 * uses; the line under the name tells which one that is now.
 */
export function DeviceSelection({ selectedDevices, onDeviceChange, disabled = false }: DeviceSelectionProps) {
  const [devices, setDevices] = useState<AudioDevice[]>([]);
  const [loading, setLoading] = useState(true);
  const [failed, setFailed] = useState(false);
  const [current, setCurrent] = useState<CurrentDevices>({ input: null, output: null });

  const inputs = devices.filter((d) => d.device_type === 'Input');
  const outputs = devices.filter((d) => d.device_type === 'Output');

  // The connected devices, and the ones macOS uses now
  const look = () => {
    invoke<AudioDevice[]>('get_audio_devices')
      .then((found) => {
        setDevices(found);
        setFailed(false);
      })
      .catch((err) => {
        console.error('Failed to fetch audio devices:', err);
        setFailed(true);
      })
      .finally(() => setLoading(false));
    invoke<CurrentDevices>('get_default_audio_devices')
      .then(setCurrent)
      .catch(() => setCurrent({ input: null, output: null }));
  };

  // macOS may switch devices while the window is in the background
  // (headphones connected), so the lists are read again on return and each
  // time a list is opened
  useEffect(() => {
    look();
    window.addEventListener('focus', look);
    return () => window.removeEventListener('focus', look);
  }, []);

  // A chosen device that is not connected now (headphones put away) stays
  // chosen: it is shown as «не підключено», the recording takes the device
  // macOS uses meanwhile (the core falls back by itself) and the chosen one
  // again once it is back. Opening Settings used to reset the choice and save
  // that, so the headphones were lost from the settings for good.
  //
  // Chosen values carry the " (input)"/" (output)" suffix (the SelectItem
  // value form below), while the list holds bare device names. A list that
  // comes back empty for a moment does not count as «not connected».
  const micAbsent = !loading && !!selectedDevices.micDevice && inputs.length > 0 && !inputs.some((d) => `${d.name} (input)` === selectedDevices.micDevice);
  const systemAbsent = !loading && !!selectedDevices.systemDevice && outputs.length > 0 && !outputs.some((d) => `${d.name} (output)` === selectedDevices.systemDevice);

  const status = (chosen: string | null, absent: boolean, now: string | null, none: boolean, noneText: string) => {
    if (failed) return 'Список пристроїв недоступний. Перевірте звук у Системних параметрах.';
    if (none) return noneText;
    if (absent) return now ? `Не підключено. Зараз: ${now}` : 'Не підключено';
    if (!chosen && now) return `Зараз: ${now}`;
    return null;
  };

  const row = (
    id: string,
    label: string,
    chosen: string | null,
    absent: boolean,
    list: AudioDevice[],
    sub: string | null,
    change: (value: string | null) => void,
  ) => (
    <SettingsRow label={label} sub={sub} htmlFor={id}>
      <Select
        value={chosen || 'default'}
        onValueChange={(value) => change(value === 'default' ? null : value)}
        onOpenChange={(open) => open && look()}
        disabled={disabled || loading}
      >
        <SelectTrigger id={id} className="w-[240px]">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="default">Як у macOS</SelectItem>
          {/* «Не підключено» is said in the line under the label; here only the name, so it is not cut */}
          {absent && chosen && <SelectItem value={chosen}>{bare(chosen)}</SelectItem>}
          {list.map((device) => (
            <SelectItem key={device.name} value={`${device.name} (${device.device_type.toLowerCase()})`}>
              {device.name}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </SettingsRow>
  );

  return (
    <>
      {row(
        'mic-selection',
        'Мікрофон',
        selectedDevices.micDevice,
        micAbsent,
        inputs,
        status(selectedDevices.micDevice, micAbsent, current.input, !loading && inputs.length === 0, 'Мікрофонів не знайдено'),
        (micDevice) => onDeviceChange({ ...selectedDevices, micDevice }),
      )}
      {row(
        'system-selection',
        'Звук комп’ютера',
        selectedDevices.systemDevice,
        systemAbsent,
        outputs,
        status(selectedDevices.systemDevice, systemAbsent, current.output, !loading && outputs.length === 0, 'Пристроїв відтворення не знайдено'),
        (systemDevice) => onDeviceChange({ ...selectedDevices, systemDevice }),
      )}
    </>
  );
}
