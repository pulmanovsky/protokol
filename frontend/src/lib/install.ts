import { useEffect, useState } from 'react';

/** What the core says about this copy of the app (install_check.rs) */
export interface OtherCopy {
  path: string;
  shown: string;
  version: string | null;
}

export interface InstallState {
  missing: string[];
  outside_applications: boolean;
  translocated: boolean;
  folder: string;
  replaces: OtherCopy | null;
  other_copies: OtherCopy[];
  version: string;
}

/** Copies the person chose to keep: not offered for the Trash again */
export const KEPT_COPIES_KEY = 'install_kept_copies';

const BUSY_EVENT = 'protokol:install-guide-busy';
let busy = true;

/**
 * The window about this copy of the app comes first at launch; the window
 * about macOS access waits until it is answered or not needed.
 */
export function setInstallGuideBusy(value: boolean): void {
  busy = value;
  window.dispatchEvent(new Event(BUSY_EVENT));
}

export function useInstallGuideBusy(): boolean {
  const [value, setValue] = useState(busy);
  useEffect(() => {
    const update = () => setValue(busy);
    window.addEventListener(BUSY_EVENT, update);
    update();
    return () => window.removeEventListener(BUSY_EVENT, update);
  }, []);
  return value;
}

/** Copies left after the person's earlier «Залишити» */
export function copiesToOffer(state: InstallState): OtherCopy[] {
  let kept: string[] = [];
  try {
    kept = JSON.parse(localStorage.getItem(KEPT_COPIES_KEY) ?? '[]');
  } catch {
    kept = [];
  }
  // The copy a move would replace is named in the move itself
  return state.other_copies.filter((c) => !kept.includes(c.path) && c.path !== state.replaces?.path);
}

export function keepCopies(paths: string[]): void {
  try {
    const kept: string[] = JSON.parse(localStorage.getItem(KEPT_COPIES_KEY) ?? '[]');
    localStorage.setItem(KEPT_COPIES_KEY, JSON.stringify(Array.from(new Set([...kept, ...paths]))));
  } catch {
    // Only a convenience: the offer comes again next time
  }
}
