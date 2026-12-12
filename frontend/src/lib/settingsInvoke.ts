import { invoke as tauriInvoke, type InvokeArgs, type InvokeOptions } from '@tauri-apps/api/core';

/**
 * `invoke` for what Settings shows: the calls still under way are counted, so
 * a settings section can appear whole once its data is in, instead of part of
 * it now and the rest a moment later (see `whenSettled`).
 */
let pending = 0;
const settled = new Set<() => void>();

export function invoke<T>(cmd: string, args?: InvokeArgs, options?: InvokeOptions): Promise<T> {
  pending += 1;
  return tauriInvoke<T>(cmd, args, options).finally(() => {
    pending -= 1;
    if (pending === 0) settled.forEach((f) => f());
  });
}

/**
 * Calls `done` once no counted call is under way and the screen has had two
 * frames to show what they brought (a call that starts right after another
 * ends is waited for too), or after `max` ms at most. Returns a cancel function.
 */
export function whenSettled(done: () => void, max: number): () => void {
  let over = false;
  let frame = 0;
  const finish = () => {
    if (over) return;
    over = true;
    settled.delete(look);
    window.clearTimeout(limit);
    window.cancelAnimationFrame(frame);
    done();
  };
  // Two frames: the state set by the last answer is drawn before the check
  function look() {
    window.cancelAnimationFrame(frame);
    frame = window.requestAnimationFrame(() => {
      frame = window.requestAnimationFrame(() => {
        if (pending === 0) finish();
      });
    });
  }
  const limit = window.setTimeout(finish, max);
  settled.add(look);
  look();
  return () => {
    over = true;
    settled.delete(look);
    window.clearTimeout(limit);
    window.cancelAnimationFrame(frame);
  };
}
