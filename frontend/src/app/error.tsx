'use client';

import { useEffect } from 'react';
import { journalRenderError } from '@/lib/journal';
import { openFeedback } from '@/lib/feedback';

/** The window a page belongs to, for the journal («island», «main window /meeting-details») */
function windowOf(path: string): string {
  const small = ['island', 'meet-bar', 'meet-pop'].find((w) => path.startsWith(`/${w}`));
  return small ?? `main window ${path}`;
}

/**
 * A page that failed to draw: the error goes to the journal (without it a
 * failed page left only a blank window and nothing to find later) and the
 * person can try again or save a problem report.
 */
export default function PageError({ error, reset }: { error: Error & { digest?: string }; reset: () => void }) {
  const path = typeof window === 'undefined' ? '' : window.location.pathname;
  const small = ['/island', '/meet-bar', '/meet-pop'].some((w) => path.startsWith(w));

  useEffect(() => {
    journalRenderError(error, windowOf(path));
  }, [error, path]);

  if (small) {
    return (
      <div className="flex h-full w-full items-center justify-center p-3 text-center text-[12.5px] text-[color:var(--muted-text)]">
        Не вдалося показати цю панель. Помилку записано в журнал.
      </div>
    );
  }

  return (
    <div className="flex h-full min-h-0 w-full flex-col overflow-y-auto p-6">
      <div className="card m-auto flex w-full max-w-[440px] flex-col gap-3 px-7 py-6" role="alert">
        <h2 className="text-[17px] font-bold text-gray-900">Не вдалося показати сторінку</h2>
        <p className="text-[13.5px] leading-snug text-gray-900">
          Помилку записано в журнал. Записи і документи не змінено. Можна спробувати ще раз або зберегти звіт про проблему.
        </p>
        <div className="flex flex-wrap gap-2 pt-1">
          <button type="button" onClick={reset} className="accent-button h-[32px] px-3.5 text-[13.5px] font-semibold">
            Спробувати ще раз
          </button>
          <button type="button" onClick={() => openFeedback('problem')} className="secondary-button h-[32px] px-3.5 text-[13.5px] font-medium">
            Зберегти звіт
          </button>
        </div>
      </div>
    </div>
  );
}
