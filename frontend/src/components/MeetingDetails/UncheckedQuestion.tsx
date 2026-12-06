'use client';

import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog';

/** How much of a transcript is read, in whole percent (by its sound when known) */
export function readPercent(p: { reviewed: number; total: number; seconds_reviewed: number; seconds_total: number }): number {
  const share = p.seconds_total > 0 ? p.seconds_reviewed / p.seconds_total : p.total > 0 ? p.reviewed / p.total : 1;
  return Math.min(99, Math.floor(share * 100));
}

/**
 * Asked before a document is made from a transcript not read to the end:
 * its errors would go into the document, and fixing them afterwards means
 * making the document again. Escape or a click outside asks nothing more.
 */
export function UncheckedQuestion({
  percent,
  update,
  onCheck,
  onAnyway,
  onClose,
}: {
  percent: number;
  /** A document is there already: it is updated, not created */
  update: boolean;
  onCheck: () => void;
  onAnyway: () => void;
  onClose: () => void;
}) {
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="max-w-[440px] gap-3 rounded-[24px] p-[18px] pb-4">
        <DialogHeader className="text-left space-y-1 pr-6">
          <DialogTitle className="text-[16px] font-bold text-gray-900">Стенограму перевірено на {percent}%</DialogTitle>
          <DialogDescription className="text-[13.5px] leading-[1.45] text-gray-700">
            Помилки в неперевірених рядках потраплять у документ. Якщо виправити їх пізніше, документ доведеться {update ? 'оновлювати' : 'створювати'} ще раз.
          </DialogDescription>
        </DialogHeader>
        <div className="flex flex-wrap justify-end gap-2">
          <button type="button" onClick={onAnyway} className="sheet-btn">
            {update ? 'Оновити все одно' : 'Створити все одно'}
          </button>
          <button type="button" onClick={onCheck} className="sheet-btn sheet-btn-blue" autoFocus>
            Перевірити зараз
          </button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
