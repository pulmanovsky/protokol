import { invoke } from '@tauri-apps/api/core';
import { relaunch } from '@tauri-apps/plugin-process';
import { toast } from '@/lib/notice';
import { confirmNative } from '@/lib/confirm';

/** What a restart now would cut short (asked from the core) */
export async function restartState(): Promise<{ recording: boolean; training: boolean }> {
  try {
    return await invoke<{ recording: boolean; training: boolean }>('api_restart_state');
  } catch {
    return { recording: false, training: false };
  }
}

/**
 * Starts the installed version: never during a recording, and during the
 * model's training only after a plain question (a restart cuts it short)
 */
export async function restartForUpdate(): Promise<void> {
  const state = await restartState();
  if (state.recording) {
    toast.info('Іде запис. Перезапустіть «Протокол» після його завершення');
    return;
  }
  if (
    state.training &&
    !(await confirmNative(
      'Перервати навчання моделі?',
      'Зараз триває навчання моделі розпізнавання. Перезапуск його перерве, і навчання доведеться почати знову.',
      'Перезапустити',
    ))
  ) {
    return;
  }
  await relaunch();
}
