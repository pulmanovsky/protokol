import React from 'react';
import { AlertTriangle, Mic, Speaker, RefreshCw } from 'lucide-react';
import { useIsLinux } from '@/hooks/usePlatform';
import { openAccessGuide } from '@/lib/access';

interface PermissionWarningProps {
  hasMicrophone: boolean;
  hasSystemAudio: boolean;
  /** Off when the person chose to record without the microphone */
  micEnabled?: boolean;
  /** macOS has not allowed something: the guide tells how to give it */
  needsAccess?: boolean;
  onRecheck: () => void;
  isRechecking?: boolean;
}

export function PermissionWarning({
  hasMicrophone,
  hasSystemAudio,
  micEnabled = true,
  needsAccess = false,
  onRecheck,
  isRechecking = false
}: PermissionWarningProps) {
  const isLinux = useIsLinux();

  // Don't show on Linux - permission handling is not needed
  if (isLinux) {
    return null;
  }

  // Don't show if both permissions are granted
  if (hasMicrophone && hasSystemAudio) {
    return null;
  }

  const isMacOS = navigator.userAgent.includes('Mac');

  const title = !hasMicrophone && !hasSystemAudio
    ? 'Немає доступу до мікрофона і до звуку Mac'
    : !hasMicrophone
      ? 'Немає доступу до мікрофона'
      : 'Звук Mac не записуватиметься';

  return (
    <section aria-label="Дозволи" className="card px-5 py-4 flex flex-col gap-3">
      <div className="flex items-start gap-3">
        <AlertTriangle className="h-5 w-5 flex-none mt-0.5 text-[color:var(--muted-text)]" aria-hidden="true" />
        <div className="flex flex-col gap-1 min-w-0">
          <h2 className="text-[13px] font-bold text-gray-900">{title}</h2>
          <p className="text-sm leading-[1.5] text-[color:var(--muted-text)]">
            {!hasMicrophone
              ? 'Без мікрофона запис не вийде. Перевірте, що мікрофон підключений і що Протокол має до нього доступ.'
              : !micEnabled
                ? 'Мікрофон у джерелах звуку вимкнено, а доступу до звуку Mac немає: запис буде без звуку.'
                : 'Мікрофон працює, але Протокол не має доступу до звуку Mac: голоси учасників дзвінка не потраплять у запис.'}
          </p>
        </div>
      </div>
      <div className="flex flex-wrap gap-2 pl-8">
        {isMacOS && needsAccess && (
          <button type="button" onClick={openAccessGuide} className="secondary-button ctl-28">
            {hasMicrophone ? <Speaker className="h-4 w-4" /> : <Mic className="h-4 w-4" />}
            Надати доступ
          </button>
        )}
        <button
          type="button"
          onClick={onRecheck}
          disabled={isRechecking}
          className="secondary-button disabled:opacity-50 ctl-28"
        >
          <RefreshCw className={`h-4 w-4 ${isRechecking ? 'animate-spin' : ''}`} />
          Перевірити знову
        </button>
      </div>
    </section>
  );
}
