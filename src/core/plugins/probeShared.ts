// Conversão compartilhada pelas páginas e pelos arquivos diretos.
import type { MediaInfo, MediaFormat, PlatformId } from '../../types';
import { probeUrlWithAdapter } from '../ytdlp/YtDlpAdapter';

export function directMediaType(pathname: string): 'audio' | 'video' | undefined {
  if (/\.(?:mp3|wav|ogg|oga|m4a|aac|flac|opus|weba|aiff|wma)$/i.test(pathname)) return 'audio';
  if (/\.(?:mp4|webm|mov|mkv|m4v|avi|flv|mpg|mpeg|wmv|ogv)$/i.test(pathname)) return 'video';
}

export async function probeWithYtdlp(url: string, options?: { proxy?: string }): Promise<Record<string, unknown>> {
  return probeUrlWithAdapter({ url, ...options });
}

const text = (value: unknown) => typeof value === 'string' ? value.trim() : '';
const positive = (value: unknown) => typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : 0;

export function resolveFormatSize(f: Record<string, unknown>, totalDuration: number): { sizeEst: string; sizeBytes: number } {
  const bytes = positive(f.filesize) || positive(f.filesize_approx)
    || Math.round(positive(f.tbr) * 125 * positive(totalDuration));
  if (!positive(bytes)) return { sizeEst: 'N/A', sizeBytes: 0 };
  const mb = bytes / 1024 / 1024;
  return {
    sizeEst: mb >= 1024 ? `${(mb / 1024).toFixed(1)} GB` : `${mb.toFixed(1)} MB`,
    sizeBytes: bytes,
  };
}

function probeSubLangs(value: unknown): string[] {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return [];
  return Object.keys(value).map(l => l.trim().toLowerCase()).filter(Boolean).sort();
}

function parseFormat(f: Record<string, unknown>, duration: number, pathExt: string): MediaFormat | undefined {
  if (!text(f.ext) && !text(f.format_id) && !text(f.vcodec) && !text(f.acodec) && !text(f.resolution)) return;
  const ext = text(f.ext).toLowerCase() || pathExt;
  const note = text(f.format_note);
  const resolution = text(f.resolution);
  const video = text(f.vcodec);
  const audio = text(f.acodec);
  if (ext === 'mhtml' || /storyboard/i.test(note) || (video === 'none' && audio === 'none')) return;

  // Alguns arquivos diretos trazem apenas a extensão. Um codec explícito
  // prevalece sobre o contêiner (WebM/MP4 também podem conter só áudio).
  let type: 'audio' | 'video' | undefined;
  if (video && video !== 'none') type = 'video';
  else if (video === 'none' || /audio only/i.test(resolution)) type = 'audio';
  else if (/\d+x\d+/i.test(resolution) || positive(f.fps)) type = 'video';
  else if (audio && audio !== 'none') type = 'audio';
  else type = directMediaType('.' + ext);
  if (!type) return;

  return {
    id: text(f.format_id) || ext || type,
    ext,
    quality: resolution || note || ext || 'N/A',
    ...resolveFormatSize(f, duration),
    codec: [video, audio].filter(c => c && c !== 'none').join(' / ') || 'N/A',
    fps: positive(f.fps) || undefined,
    type,
  };
}

function displayDuration(seconds: number) {
  if (!seconds) return '';
  const whole = Math.floor(seconds);
  const parts = [Math.floor(whole / 60) % 60, whole % 60];
  if (whole >= 3600) parts.unshift(Math.floor(whole / 3600));
  return parts.map(n => String(n).padStart(2, '0')).join(':');
}

export function buildMediaInfoFromProbe(metadata: Record<string, unknown>, url: string, platform: PlatformId): MediaInfo {
  const duration = positive(metadata.duration);
  const parsed = new URL(url);
  const pathExt = directMediaType(parsed.pathname) ? parsed.pathname.split('.').pop()!.toLowerCase() : '';
  const formats: MediaFormat[] = [];
  const rawFormats = Array.isArray(metadata.formats) ? metadata.formats : [metadata];
  for (const raw of rawFormats) {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) continue;
    const format = parseFormat(raw, duration, pathExt);
    if (format) formats.push(format);
  }
  if (!formats.length) throw new Error('Nenhum formato de áudio ou vídeo disponível.');
  const main = formats.find(f => f.type === 'video') ?? formats[0];
  const author = text(metadata.uploader) || text(metadata.channel);
  return {
    id: text(metadata.id) || crypto.randomUUID(),
    title: text(metadata.title) || parsed.pathname.split('/').pop() || parsed.hostname,
    author,
    channel: text(metadata.channel) || author,
    duration: text(metadata.duration_string) || displayDuration(duration),
    durationSeconds: duration,
    resolution: text(metadata.resolution) || undefined,
    sizeEst: main.sizeEst,
    formats,
    codec: main.codec,
    type: main.type,
    publishDate: text(metadata.upload_date) || undefined,
    views: typeof metadata.view_count === 'number' ? metadata.view_count.toLocaleString() : undefined,
    platform,
    originalUrl: url,
    thumbnailUrl: text(metadata.thumbnail),
    description: text(metadata.description) || undefined,
    status: 'success',
    subtitleLangs: {
      manual: probeSubLangs(metadata.subtitles),
      auto: probeSubLangs(metadata.automatic_captions),
    },
  };
}
