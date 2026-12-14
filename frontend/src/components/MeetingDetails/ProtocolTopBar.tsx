'use client';
import { confirmNative } from '@/lib/confirm';

import { ArrowRight, Check, ChevronDown, Copy, Download, ListChecks, Loader2, RefreshCw, Undo2, Users } from 'lucide-react';
import { OPEN_SPEAKERS_EVENT } from '@/lib/timeline';
import { ToolbarMenu } from './ToolbarMenu';
import { CitadelMark, useCitadelSending } from './CitadelSendSheet';
import { CollapsedSidebarToggle } from '@/components/PageHeader';

export type ProtocolStatus = 'draft' | 'approved';
export type MeetingStep = 'transcript' | 'document';

interface ProtocolTopBarProps {
  title: string;
  createdAt?: string;
  durationSeconds: number | null;
  status: ProtocolStatus;
  hasProtocol: boolean;
  isGenerating: boolean;
  isExporting: boolean;
  isSavingStatus: boolean;
  onRegenerate: () => void;
  onToggleApproved: () => void;
  onExportDocx: () => void;
  onExportPdf?: () => void;
  /** Two steps: check the transcript, then the document */
  step: MeetingStep;
  onStep: (step: MeetingStep) => void;
  /** People heard in the meeting */
  people?: number;
  /** Lines of the transcript read and in all (null: not known yet) */
  review?: { reviewed: number; total: number } | null;
  /** «Почати / Продовжити перевірку»: the first line not read */
  onCheck?: () => void;
}

function duration(durationSeconds: number | null): string | null {
  if (!durationSeconds || durationSeconds <= 0) return null;
  const minutes = Math.max(1, Math.round(durationSeconds / 60));
  return minutes >= 60 ? `${Math.floor(minutes / 60)} год ${minutes % 60} хв` : `${minutes} хв`;
}

/**
 * The right of the document's toolbar, in the same order and look as on the
 * transcript: people, create again, «Копіювати», «Citadel» (when connected),
 * «Експорт ⌄» (DOCX, PDF).
 */
export function DocumentActions({
  hasProtocol,
  isGenerating,
  isExporting,
  onRegenerate,
  onExportDocx,
  onExportPdf,
  onCopy,
  onSendCitadel,
  approved,
}: Pick<ProtocolTopBarProps, 'hasProtocol' | 'isGenerating' | 'isExporting' | 'onRegenerate' | 'onExportDocx' | 'onExportPdf'> & {
  onCopy: () => void;
  /** The «Citadel» button, only when Citadel is connected in Settings */
  onSendCitadel?: () => void;
  /** The document is approved: only then does «Citadel» send */
  approved?: boolean;
}) {
  const citadelSending = useCitadelSending();
  return (
    <>
      <button type="button" className="tv-icon" onClick={() => window.dispatchEvent(new Event(OPEN_SPEAKERS_EVENT))} aria-label="Спікери" title="Спікери: голоси, імена, ролі">
        <Users className="h-4 w-4" />
      </button>
      <button
        type="button"
        className="tv-icon"
        onClick={async () => {
          // A document that exists is not thrown away by a stray click
          if (hasProtocol && !(await confirmNative('Створити документ заново?', 'Поточний текст замінить нова версія. Попередня збережеться як резервна.', 'Створити заново'))) return;
          onRegenerate();
        }}
        disabled={isGenerating}
        aria-label={hasProtocol ? 'Створити заново' : 'Створити документ'}
        title={hasProtocol ? 'Створити заново' : 'Створити документ'}
      >
        {isGenerating ? <Loader2 className="h-4 w-4 animate-spin" /> : <RefreshCw className="h-4 w-4" />}
      </button>
      <span className="tb-sep" aria-hidden="true" />
      <button type="button" className="tb-btn" onClick={onCopy} disabled={!hasProtocol} title={hasProtocol ? 'Копіювати документ' : 'Документа ще немає'}>
        <Copy className="h-4 w-4" />
        <span className="tb-label">Копіювати</span>
      </button>
      {onSendCitadel && (
        <button
          type="button"
          className="tb-btn"
          onClick={() => !citadelSending && onSendCitadel()}
          disabled={!hasProtocol || !approved}
          aria-busy={citadelSending}
          title={
            citadelSending ? 'Надсилання в Citadel…' : !hasProtocol ? 'Документа ще немає' : !approved ? 'Спершу затвердіть документ' : 'Надіслати документ у Citadel'
          }
        >
          <CitadelMark className="h-4 w-4" moving={citadelSending} />
          <span className="tb-label">Citadel</span>
        </button>
      )}
      <ToolbarMenu
        label="Експорт"
        icon={isExporting ? <Loader2 className="h-4 w-4 animate-spin" /> : <Download className="h-4 w-4" />}
        disabled={!hasProtocol || isExporting}
        items={[
          { label: 'Документ у DOCX…', run: onExportDocx },
          ...(onExportPdf ? [{ label: 'Документ у PDF…', run: onExportPdf }] : []),
        ]}
      />
    </>
  );
}

/**
 * The meeting's header, the same on both pages: the full title with
 * «тип · тривалість · люди · Затверджено» under it, the «Стенограма |
 * Документ» switch and one main action of a fixed width («Далі: документ»
 * or «Затвердити / У чернетку»). The title takes all the room left.
 */
export function ProtocolTopBar({
  title,
  durationSeconds,
  status,
  hasProtocol,
  isGenerating,
  isExporting,
  isSavingStatus,
  onRegenerate,
  onToggleApproved,
  onExportDocx,
  onExportPdf,
  step,
  onStep,
  people,
  review,
  onCheck,
}: ProtocolTopBarProps) {
  const approved = status === 'approved';
  const meta = [duration(durationSeconds), people ? `${people} ${people === 1 ? 'людина' : people < 5 ? 'людини' : 'людей'}` : null].filter(Boolean).join(' · ');

  return (
    <header data-tauri-drag-region data-notice-anchor className="page-toolbar protocol-bar @container">
      <CollapsedSidebarToggle />
      <div data-tauri-drag-region className="page-toolbar-title">
        <h1 data-tauri-drag-region title={title}>{title}</h1>
        {(meta || approved) && (
          <p data-tauri-drag-region>
            {meta}
            {approved && (
              <>
                {meta ? ' · ' : ''}
                <span className="font-semibold text-[color:var(--green-text)]">Затверджено</span>
              </>
            )}
          </p>
        )}
      </div>

      <div className="page-toolbar-actions">
      <div className="step-switch step-switch-lg" role="tablist" aria-label="Сторінка запису">
        <button type="button" role="tab" aria-selected={step === 'transcript'} data-on={step === 'transcript'} onClick={() => onStep('transcript')} title="Стенограма">
          Стенограма
        </button>
        <button type="button" role="tab" aria-selected={step === 'document'} data-on={step === 'document'} onClick={() => onStep('document')} title="Документ">
          Документ
        </button>
      </div>

      {/* One main action, the same width on both pages, so nothing moves.
          On the transcript: reading it to the end first, then the document */}
      {step === 'transcript' && review && review.total > 0 && review.reviewed < review.total && onCheck ? (
        <button
          type="button"
          className="accent-button protocol-main whitespace-nowrap ctl-36"
          title={`Перейти до першого неперевіреного рядка · перевірено ${review.reviewed} з ${review.total}`}
          onClick={onCheck}
        >
          <ListChecks className="h-4 w-4 flex-none" />
          <span className="protocol-main-long">{review.reviewed > 0 ? 'Продовжити перевірку' : 'Почати перевірку'}</span>
          <span className="protocol-main-short">Перевірити</span>
        </button>
      ) : step === 'transcript' ? (
        // An empty transcript has nothing to make a document from: the same
        // button, greyed, so the row does not change
        <button
          type="button"
          className="accent-button protocol-main whitespace-nowrap ctl-36 disabled:opacity-50"
          title={review && review.total === 0 ? 'Стенограма порожня: документ скласти не з чого' : 'Перейти до документа'}
          disabled={!!review && review.total === 0}
          onClick={() => onStep('document')}
        >
          <span className="protocol-main-long">Далі: документ</span>
          <span className="protocol-main-short">Документ</span>
          <ArrowRight className="h-4 w-4 flex-none" />
        </button>
      ) : (
        <button
          type="button"
          onClick={onToggleApproved}
          disabled={!hasProtocol || isSavingStatus}
          className={`${approved ? 'secondary-button' : 'accent-button'} protocol-main whitespace-nowrap disabled:opacity-50 ctl-36`}
          title={approved ? 'Повернути документ у чернетку' : 'Затвердити документ'}
        >
          {approved ? <Undo2 className="h-4 w-4" /> : <Check className="h-4 w-4" />}
          {approved ? 'У чернетку' : 'Затвердити'}
        </button>
      )}
      </div>
    </header>
  );
}
