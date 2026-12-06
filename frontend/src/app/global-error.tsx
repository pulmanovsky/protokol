'use client';

import { useEffect } from 'react';
import { journalRenderError } from '@/lib/journal';

/**
 * The window's frame itself failed to draw (app/error.tsx covers the pages):
 * the error goes to the journal and the window can be loaded again.
 */
export default function WindowError({ error }: { error: Error & { digest?: string } }) {
  useEffect(() => {
    journalRenderError(error, `window frame ${typeof window === 'undefined' ? '' : window.location.pathname}`);
  }, [error]);

  return (
    <html lang="uk">
      <body
        style={{
          margin: 0,
          height: '100vh',
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'center',
          padding: 24,
          boxSizing: 'border-box',
          font: '14px -apple-system, BlinkMacSystemFont, sans-serif',
          textAlign: 'center',
          color: 'CanvasText',
          background: 'Canvas',
        }}
      >
        <div style={{ maxWidth: 420 }}>
          <p style={{ fontWeight: 700, fontSize: 17, margin: '0 0 8px' }}>Не вдалося показати вікно</p>
          <p style={{ margin: '0 0 16px', lineHeight: 1.4 }}>Помилку записано в журнал. Записи і документи не змінено.</p>
          <button type="button" onClick={() => window.location.reload()} style={{ font: 'inherit', padding: '6px 14px', borderRadius: 8 }}>
            Завантажити знову
          </button>
        </div>
      </body>
    </html>
  );
}
