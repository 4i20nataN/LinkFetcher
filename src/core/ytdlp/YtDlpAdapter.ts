import { probeCache } from './metadataCache';
import type { ProbeOptions, SearchOptions, SearchResult } from '../../types';

function isTauri(): boolean {
  return typeof window !== 'undefined' && ('__TAURI__' in window || '__TAURI_INTERNALS__' in window);
}

function isDesktop(): boolean {
  return typeof window !== 'undefined' && !!(window as any).electron?.invoke;
}

async function callDesktop<T>(channel: string, payload?: unknown): Promise<T> {
  const electron = window.electron;
  if (isDesktop() && electron) {
    return electron.invoke(channel, payload) as Promise<T>;
  }
  throw new Error('Desktop bridge unavailable');
}

async function callTauri<T>(command: string, payload?: unknown): Promise<T> {
  const { invoke } = await import('@tauri-apps/api/core');
  // Tauri resolve o parâmetro pela chave: tudo vai aninhado em `options`.
  const args = payload === undefined ? undefined : { options: payload };
  return invoke<T>(command, args as Record<string, unknown>);
}

/** Tauri rejeita com string crua (sem Error): extrai a mensagem p/ a UI. */
export function adapterErrorMessage(err: unknown, fallback: string): string {
  if (typeof err === 'string' && err) return err;
  if (err instanceof Error && err.message) return err.message;
  const m = (err as { message?: unknown })?.message;
  if (typeof m === 'string' && m) return m;
  return fallback;
}

import { isAndroid } from '../platform';
export { isAndroid };

export function probeUrlWithAdapter(options: ProbeOptions): Promise<Record<string, unknown>> {
  const key = JSON.stringify([options.url, options.proxy ?? '']);
  return probeCache.load(key, async () => {
    if (isTauri()) return callTauri<Record<string, unknown>>('ytdlp_probe', options);
    if (isDesktop()) return callDesktop<Record<string, unknown>>('yt-dlp-probe', options);
    throw new Error('No transport available (requires app)');
  });
}

export async function probePlaylistWithAdapter(options: { url: string; proxy?: string }): Promise<any> {
  if (isTauri()) {
    return callTauri<any>('ytdlp_probe_playlist', options);
  }
  if (isDesktop()) {
    return callDesktop<any>('yt-dlp-probe-playlist', options);
  }
  throw new Error('No transport available (requires app)');
}

export async function searchVideosWithAdapter(options: SearchOptions): Promise<SearchResult[]> {
  if (isTauri()) {
    return callTauri<SearchResult[]>('ytdlp_search', options);
  }
  if (isDesktop()) {
    return callDesktop<SearchResult[]>('yt-dlp-search', options);
  }
  throw new Error('No transport available (requires app)');
}

export async function getYtDlpStatusWithAdapter(): Promise<{ ready: boolean; binaryPath?: string; version?: string; missing?: string[] }> {
  if (isTauri()) {
    return callTauri<{ ready: boolean; binaryPath?: string; version?: string; missing?: string[] }>('ytdlp_status');
  }
  if (isDesktop()) {
    return callDesktop<{ ready: boolean; binaryPath?: string }>('yt-dlp-status');
  }
  return { ready: false };
}
