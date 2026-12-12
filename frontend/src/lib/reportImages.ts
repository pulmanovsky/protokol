/**
 * Screenshots for a report. Every picture is drawn again at most 2560 px on
 * its long side and saved as JPEG, so a 5K screenshot stays well under a
 * megabyte and nothing of the original file (its name, place, camera, colour
 * profile) goes along. Pictures come from the file picker, ⌘V, or a drop on
 * the window (`reportDrop`).
 */

export interface ReportImage {
  id: number;
  /** JPEG, base64, for the core (`api_report_add_image`) */
  data: string;
  /** The same picture as a data: URL, for the thumbnail */
  url: string;
  bytes: number;
}

const LONG_SIDE = 2560;
const QUALITY = 0.85;
let next = 1;

const MIME: Record<string, string> = {
  png: 'image/png',
  jpg: 'image/jpeg',
  jpeg: 'image/jpeg',
  heic: 'image/heic',
  gif: 'image/gif',
  webp: 'image/webp',
  tif: 'image/tiff',
  tiff: 'image/tiff',
  bmp: 'image/bmp',
};

/** The picture type by a file's ending, for a dropped file */
export function mimeOf(path: string): string | null {
  const ext = path.split('.').pop()?.toLowerCase() ?? '';
  return MIME[ext] ?? null;
}

function readAsDataUrl(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const r = new FileReader();
    r.onload = () => resolve(String(r.result));
    r.onerror = () => reject(new Error('Файл не прочитано'));
    r.readAsDataURL(blob);
  });
}

function load(url: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error('Це не зображення або його формат не підтримується'));
    img.src = url;
  });
}

/** A picture (a data: URL) made smaller and re-encoded */
export async function fromDataUrl(source: string): Promise<ReportImage> {
  const img = await load(source);
  const scale = Math.min(1, LONG_SIDE / Math.max(img.naturalWidth, img.naturalHeight));
  const w = Math.max(1, Math.round(img.naturalWidth * scale));
  const h = Math.max(1, Math.round(img.naturalHeight * scale));
  const canvas = document.createElement('canvas');
  canvas.width = w;
  canvas.height = h;
  const ctx = canvas.getContext('2d');
  if (!ctx) throw new Error('Зображення не оброблено');
  // JPEG has no transparency: a white ground under transparent parts
  ctx.fillStyle = '#ffffff';
  ctx.fillRect(0, 0, w, h);
  ctx.drawImage(img, 0, 0, w, h);
  const url = canvas.toDataURL('image/jpeg', QUALITY);
  const data = url.slice(url.indexOf(',') + 1);
  return { id: next++, data, url, bytes: Math.floor((data.length * 3) / 4) };
}

export async function fromBlob(blob: Blob): Promise<ReportImage> {
  return fromDataUrl(await readAsDataUrl(blob));
}

/** A dropped file's bytes (base64, from the core) as a picture */
export async function fromBase64(base64: string, mime: string): Promise<ReportImage> {
  return fromDataUrl(`data:${mime};base64,${base64}`);
}

/**
 * While the report form is open it takes files dropped on the window
 * (app/layout.tsx asks here first), so a dropped screenshot is not taken for
 * audio to import
 */
export const reportDrop: { take: ((paths: string[]) => void) | null } = { take: null };
