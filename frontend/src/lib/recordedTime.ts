// Recording time on the «Сьогодні» tiles (no imports: recordedTime.test.mjs runs it in plain Node)

/** Ukrainian plural of minutes, as lib/plural.ts */
function minutesWord(n: number): string {
  const d = n % 10;
  const t = n % 100;
  if (d === 1 && t !== 11) return 'хвилина';
  if (d >= 2 && d <= 4 && (t < 12 || t > 14)) return 'хвилини';
  return 'хвилин';
}

/**
 * Recording time for a tile: minutes under an hour (3 minutes are not
 * «0,0 годин»), hours with one decimal from an hour on. A decimal takes
 * «години» (7,7 години); whole minutes take the usual plural.
 */
export function recordedTime(seconds: number): { value: string; unit: string } {
  if (!(seconds > 0)) return { value: '0', unit: 'годин' };
  const minutes = Math.max(1, Math.round(seconds / 60));
  // 59,6 minutes round to 60: shown as an hour
  if (minutes < 60) return { value: String(minutes), unit: minutesWord(minutes) };
  return { value: (seconds / 3600).toFixed(1).replace('.', ','), unit: 'години' };
}

/** The same time inside a line: «45 хв», «6,1 год» */
export function shortTime(seconds: number): string {
  const time = recordedTime(seconds);
  if (time.value === '0') return '0';
  return `${time.value} ${time.unit.startsWith('хв') ? 'хв' : 'год'}`;
}
