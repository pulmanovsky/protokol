import { invoke } from '@tauri-apps/api/core';

/** A native «are you sure?»: `window.confirm` shows nothing in the app's web view (and says yes) */
export async function confirmNative(title: string, message: string, ok: string, cancel = 'Скасувати', destructive = false): Promise<boolean> {
  try {
    return await invoke<boolean>('api_confirm', { title, message, ok, cancel, destructive });
  } catch {
    return false;
  }
}

/** The same before something is deleted: Enter and Esc both mean «Скасувати», deleting takes a click */
export function confirmDelete(title: string, message: string, ok = 'Видалити'): Promise<boolean> {
  return confirmNative(title, message, ok, 'Скасувати', true);
}
