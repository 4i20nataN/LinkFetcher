/** Detecção leve de plataforma sem puxar o adapter do yt-dlp para o bundle inicial. */
export function isAndroid(): boolean {
  return typeof navigator !== 'undefined' && /Android/i.test(navigator.userAgent);
}
