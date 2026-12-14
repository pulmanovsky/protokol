"use client";

import { AlertTriangle, CheckCircle2, Clock, FileCheck2, FilePlus, FileX2, ListChecks, RefreshCw } from 'lucide-react';
import type { RecordStatus, StatusIcon } from '@/lib/recordState';

const ICONS: Record<StatusIcon, typeof Clock> = {
  read: ListChecks,
  clock: Clock,
  refresh: RefreshCw,
  approve: FileCheck2,
  create: FilePlus,
  check: CheckCircle2,
  alert: AlertTriangle,
  empty: FileX2,
};

export function StatusIconOf({ status, className, strokeWidth = 2.4 }: { status: RecordStatus; className?: string; strokeWidth?: number }) {
  const Icon = ICONS[status.icon];
  return <Icon className={className ?? 'w-3 h-3'} strokeWidth={strokeWidth} aria-hidden="true" />;
}

/** The record's state in a list column, as macOS lists show one: an icon in the state's colour and the
 *  words «Перевірено 40%», «Затверджено» (short enough for the 212 pt sidebar); no capsule, which on
 *  macOS 27 reads as a button */
export function RecordStatusChip({ status }: { status: RecordStatus }) {
  return (
    <span className={`rs-chip rs-${status.tone}`} title={status.chip}>
      <StatusIconOf status={status} className="w-4 h-4 flex-none" strokeWidth={2} />
      <span className="truncate">{status.chip}</span>
    </span>
  );
}

/** The same state as a small line under a title (the sidebar) */
export function RecordStatusLine({ status, className = '' }: { status: RecordStatus; className?: string }) {
  return (
    <span className={`rs-line rs-${status.tone} flex min-w-0 items-center gap-[5px] text-[11px] leading-tight truncate ${className}`}>
      <StatusIconOf status={status} className="w-3 h-3 flex-none" />
      <span className="truncate">{status.chip}</span>
    </span>
  );
}
