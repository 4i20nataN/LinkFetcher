import { afterEach, describe, expect, it, vi } from 'vitest';
import type { DownloadItem } from '../../types';
import { DownloadEngine } from './DownloadEngine';

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));

const state = DownloadEngine as unknown as { items: DownloadItem[] };
const downloads = () => invoke.mock.calls.filter(([command]) => command === 'ytdlp_download');

afterEach(() => {
  vi.unstubAllGlobals();
  vi.resetAllMocks();
  state.items = [];
});

describe('tentativas assíncronas', () => {
  it('retomada aguarda o processo e o cancelamento, sem reaplicar eventos antigos', async () => {
    vi.stubGlobal('window', { __TAURI_INTERNALS__: {}, addEventListener: vi.fn(), removeEventListener: vi.fn() });
    vi.stubGlobal('localStorage', { getItem: vi.fn(), setItem: vi.fn() });
    const id = 'dl_resume';
    state.items = [{ id, title: 'Test', status: 'paused' } as DownloadItem];
    let rejectOld!: (error: Error) => void;
    let finishKill!: () => void;
    let finishNew!: (file: string) => void;
    invoke.mockImplementation((cmd: string) => {
      if (cmd === 'ytdlp_cancel') return new Promise<void>(resolve => { finishKill = resolve; });
      if (cmd !== 'ytdlp_download') throw new Error(cmd);
      if (downloads().length === 1) return new Promise((_, reject) => { rejectOld = reject; });
      return new Promise<string>(resolve => { finishNew = resolve; });
    });
    listen.mockImplementation(async (_name, callback) => {
      callback({ payload: { id, type: 'error', message: 'before invoke' } });
      return vi.fn();
    });
    DownloadEngine.resumeDownload(id);
    await vi.waitFor(() => expect(downloads()).toHaveLength(1));
    const oldListener = listen.mock.calls[0][1];
    DownloadEngine.pauseDownload(id);
    DownloadEngine.resumeDownload(id);
    rejectOld(new Error('cancelled'));
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(downloads()).toHaveLength(1);
    finishKill();
    await vi.waitFor(() => expect(downloads()).toHaveLength(2));
    oldListener({ payload: { id, type: 'error', message: 'stale' } });
    expect(state.items[0].status).toBe('downloading');
    finishNew('/tmp/test.mp4');
    await vi.waitFor(() => expect(state.items[0].status).toBe('completed'));
    expect(invoke.mock.calls.some(([cmd]) => cmd === 'fs_get_downloads_path')).toBe(false);
  });

  it('Android descarta um poll antigo após pausar e retomar', async () => {
    vi.stubGlobal('navigator', { userAgent: 'Android' });
    vi.stubGlobal('window', { __TAURI_INTERNALS__: {}, addEventListener: vi.fn(), removeEventListener: vi.fn() });
    vi.stubGlobal('localStorage', { getItem: vi.fn(), setItem: vi.fn() });
    const id = 'dl_android';
    state.items = [{ id, title: 'Android', status: 'paused', progress: 0 } as DownloadItem];
    const engine = DownloadEngine as unknown as {
      pollProgress: (id: string, attempt: symbol) => Promise<void>;
      attempts: Map<string, symbol>;
    };
    let finishDownload!: (path: string) => void;
    let finishPoll!: (snapshot: unknown) => void;
    invoke.mockImplementation((cmd: string) => {
      if (cmd === 'ytdlp_download') return new Promise<string>(resolve => { finishDownload = resolve; });
      if (cmd === 'ytdlp_job_progress') return new Promise(resolve => { finishPoll = resolve; });
      return Promise.resolve();
    });
    listen.mockResolvedValue(vi.fn());
    DownloadEngine.resumeDownload(id);
    await vi.waitFor(() => expect(downloads()).toHaveLength(1));
    const poll = engine.pollProgress(id, engine.attempts.get(id)!);
    await vi.waitFor(() => expect(finishPoll).toBeDefined());
    DownloadEngine.pauseDownload(id);
    finishDownload('old.mp4');
    DownloadEngine.resumeDownload(id);
    await vi.waitFor(() => expect(downloads()).toHaveLength(2));
    finishPoll({ active: true, percent: 80 });
    await poll;
    expect(state.items[0].progress).toBe(0);
    finishDownload('new.mp4');
    await vi.waitFor(() => expect(state.items[0].filePath).toBe('new.mp4'));
  });
});
