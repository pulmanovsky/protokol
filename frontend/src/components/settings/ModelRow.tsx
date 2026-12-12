import React from 'react';
import { Check, Trash2 } from 'lucide-react';

export type ModelRowState = 'used' | 'ready' | 'missing' | 'downloading' | 'failed' | 'damaged';

/** «3,1 ГБ», «834 МБ»: sizes the way macOS writes them in Ukrainian */
export function sizeText(mb: number): string {
  if (mb >= 1000) return `${(mb / 1000).toFixed(1).replace('.', ',')} ГБ`;
  return `${Math.round(mb)} МБ`;
}

/**
 * One model in a settings list: name with at most one tag, one quiet line
 * (what it is for · size), and on the right its state or the one action it
 * needs. The same row for the recognition models and the document models.
 */
export function ModelRow({
  name,
  note,
  recommended = false,
  state,
  progress,
  progressText,
  problem,
  cancelling = false,
  onUse,
  onDownload,
  onCancel,
  onDelete,
}: {
  name: string;
  note?: React.ReactNode;
  recommended?: boolean;
  state: ModelRowState;
  /** 0–100 while downloading */
  progress?: number;
  progressText?: string;
  problem?: string;
  cancelling?: boolean;
  onUse?: () => void;
  onDownload?: () => void;
  onCancel?: () => void;
  /** Absent: the model cannot be removed now (it is the one in use) */
  onDelete?: () => void;
}) {
  return (
    <div className="settings-row model-row">
      <div className="flex min-w-0 flex-1 flex-col">
        <div className="flex min-w-0 items-center gap-2">
          <span className="truncate font-medium">{name}</span>
          {recommended && <span className="model-tag">Рекомендовано</span>}
        </div>
        {note && <span className="settings-sub">{note}</span>}
        {problem && <span className="settings-sub model-problem">{problem}</span>}
        {state === 'downloading' && (
          <div className="mt-1.5 flex flex-col gap-1">
            <div className="model-bar" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(progress ?? 0)}>
              <i style={{ width: `${Math.max(0, Math.min(100, progress ?? 0))}%` }} />
            </div>
            <span className="settings-sub tabular-nums">
              {cancelling ? 'Скасування…' : `${Math.round(progress ?? 0)} %${progressText ? ` · ${progressText}` : ''}`}
            </span>
          </div>
        )}
      </div>
      <div className="flex flex-none items-center gap-2">
        {state === 'used' && (
          <span className="model-used">
            <Check className="h-4 w-4" aria-hidden="true" />
            Використовується
          </span>
        )}
        {state === 'ready' && (
          <>
            {onUse && (
              <button type="button" className="settings-button" onClick={onUse}>
                Вибрати
              </button>
            )}
            {onDelete && (
              <button type="button" className="settings-icon-button" onClick={onDelete} title="Видалити модель з цього Mac" aria-label={`Видалити модель ${name}`}>
                <Trash2 className="h-4 w-4" aria-hidden="true" />
              </button>
            )}
          </>
        )}
        {state === 'missing' && onDownload && (
          <button type="button" className="settings-button" onClick={onDownload}>
            Завантажити
          </button>
        )}
        {state === 'downloading' && onCancel && !cancelling && (
          <button type="button" className="settings-button" onClick={onCancel}>
            Скасувати
          </button>
        )}
        {state === 'failed' && onDownload && (
          <button type="button" className="settings-button" onClick={onDownload}>
            Повторити
          </button>
        )}
        {state === 'damaged' && (
          <>
            {onDownload && (
              <button type="button" className="settings-button" onClick={onDownload}>
                Завантажити знову
              </button>
            )}
            {onDelete && (
              <button type="button" className="settings-icon-button" onClick={onDelete} title="Видалити пошкоджений файл" aria-label={`Видалити модель ${name}`}>
                <Trash2 className="h-4 w-4" aria-hidden="true" />
              </button>
            )}
          </>
        )}
      </div>
    </div>
  );
}
