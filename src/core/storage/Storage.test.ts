import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { StorageService } from './Storage';
import { linkKeys } from './linksBackup';
import { hasPendingDownloads } from './downloadGuard';

const { getItems } = vi.hoisted(() => ({ getItems: vi.fn() }));
vi.mock('../engine/DownloadEngine', () => ({ DownloadEngine: { getItems } }));

const store = new Map<string, string>();
const setItem = vi.fn((key: string, raw: string) => { store.set(key, raw); });
const removeItem = vi.fn((key: string) => { store.delete(key); });
const link = { url: 'https://example.org/one', title: 'One', platform: 'generic' };

beforeEach(() => {
  store.clear();
  vi.resetAllMocks();
  vi.stubGlobal('localStorage', { getItem: (key: string) => store.get(key) ?? null, setItem, removeItem });
});
afterEach(() => { vi.unstubAllGlobals(); });

describe('backup de links', () => {
  it('deduplica por lista, preserva notas e grava cada chave alterada uma vez', () => {
    const first = { ...link, notes: 'preservar', dateAdded: '2026-01-01', id: 'original', thumbnailUrl: '' };
    store.set(linkKeys.favorites, JSON.stringify([first]));
    const links = Array.from({ length: 1000 }, (_, i) => ({ url: 'https://example.org/' + i }));
    const payload = JSON.stringify({
      favorites: [link, link, ...links], downloads: [link, link], downloadLater: [link, link],
    });
    expect(StorageService.importLinksBackup(payload)).toEqual({ imported: 1002, duplicates: 4, errors: [] });
    expect(setItem).toHaveBeenCalledTimes(3);
    expect(StorageService.getFavorites().at(-1)).toEqual(first);
    const exported = StorageService.exportLinksBackup();
    expect(JSON.parse(exported).favorites).toHaveLength(1001);
    expect(exported).not.toContain('preservar');
    expect(StorageService.importLinksBackup(exported)).toEqual({ imported: 0, duplicates: 1003, errors: [] });
    expect(setItem).toHaveBeenCalledTimes(3);
  });

  it.each([
    'null', '[]', '{}', '{', '{"version":2,"favorites":[]}', '{"favorites":{}}',
    ...[null, 123, {}, { url: 'abc' }, { url: 'file:///tmp/sample' }, { ...link, title: [] },
      { ...link, platform: 3 }].map(item => JSON.stringify({ favorites: [link], downloads: [item] })),
  ])('rejeita backup inválido antes de escrever: %s', raw => {
    expect(StorageService.importLinksBackup(raw)).toMatchObject({ imported: 0, errors: ['invalid'] });
    expect(setItem).not.toHaveBeenCalled();
  });

  it('desfaz gravações anteriores se faltar espaço durante a importação', () => {
    store.set(linkKeys.favorites, '[]');
    setItem.mockImplementation((key, value) => {
      if (key === linkKeys.downloads) throw new Error('quota');
      store.set(key, value);
    });
    const payload = JSON.stringify({ favorites: [link], downloadLater: [link], downloads: [link] });
    expect(StorageService.importLinksBackup(payload)).toMatchObject({ imported: 0, errors: ['storage'] });
    expect([...store]).toEqual([[linkKeys.favorites, '[]']]);
  });

  it('não sobrescreve dados locais ilegíveis nem exporta uma cópia incompleta', () => {
    store.set(linkKeys.favorites, '[null]');
    expect(StorageService.getFavorites()).toEqual([]);
    expect(StorageService.importLinksBackup(JSON.stringify({ favorites: [link] })).imported).toBe(0);
    expect(() => StorageService.exportLinksBackup()).toThrow();
    expect(StorageService.toggleFavorite({ ...link, platform: 'generic', id: 'id', thumbnailUrl: '' })).toBe(false);
    expect(setItem).not.toHaveBeenCalled();
  });
});

describe('reset', () => {
  it('remove histórico e cópias, preservando licença, baixar depois e chaves alheias', () => {
    const preserved = ['license', linkKeys.downloadLater, 'unrelated'];
    const cleared = [linkKeys.downloads, linkKeys.downloads + '.bak', linkKeys.downloads + '.corrupt',
      'universal_downloader_analyzer_state', 'universal_downloader_settings', linkKeys.favorites];
    for (const key of [...preserved, ...cleared]) store.set(key, 'data');
    StorageService.clearAllData();
    expect([...store.keys()]).toEqual(preserved);
  });

  it.each(['downloading', 'queued', 'paused'])('bloqueia importação e reset durante %s', status => {
    getItems.mockReturnValue([{ status }]);
    expect(hasPendingDownloads()).toBe(true);
    getItems.mockReturnValue([{ status: 'completed' }, { status: 'failed' }, { status: 'cancelled' }]);
    expect(hasPendingDownloads()).toBe(false);
  });
});
