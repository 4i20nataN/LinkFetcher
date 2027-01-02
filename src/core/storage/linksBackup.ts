import type { DownloadItem, FavoriteItem, PlatformId } from '../../types';
import { PLATFORM_REGISTRY } from '../plugins/platformConfigs';

export const linkKeys = {
  favorites: 'universal_downloader_favorites',
  downloadLater: 'universal_downloader_later',
  downloads: 'universal_downloader_items',
} as const;
type Collection = keyof typeof linkKeys;
type Link = Pick<FavoriteItem, 'url' | 'title' | 'platform'>;
const collections = Object.keys(linkKeys) as Collection[];
const platforms = new Map<string, PlatformId>(PLATFORM_REGISTRY.map(p => [p.id, p.id]));

function parseLink(value: unknown): Link {
  if (!value || typeof value !== 'object') throw new Error('Invalid link');
  const { url, title, platform } = value as Record<string, unknown>;
  if (typeof url !== 'string' || !/^https?:\/\//i.test(url.trim())
    || (title !== undefined && typeof title !== 'string')
    || (platform !== undefined && typeof platform !== 'string')) throw new Error('Invalid link');
  const parsed = new URL(url.trim());
  if (!parsed.hostname) throw new Error('Missing hostname');
  return { url: url.trim(), title: title || '', platform: platforms.get(platform || '') ?? 'generic' };
}

function parseBackup(json: string): Partial<Record<Collection, Link[]>> {
  const data = JSON.parse(json);
  if (!data || typeof data !== 'object' || Array.isArray(data)
    || (data.version !== undefined && data.version !== 1)
    || !collections.some(key => key in data)) throw new Error('Invalid backup');
  const result: Partial<Record<Collection, Link[]>> = {};
  for (const key of collections) {
    if (!(key in data)) continue;
    if (!Array.isArray(data[key])) throw new Error('Invalid collection');
    result[key] = data[key].map(parseLink);
  }
  return result;
}

function readCollection(raw: string | null, key: Collection): Array<FavoriteItem | DownloadItem> {
  if (raw === null) return [];
  const items = JSON.parse(raw);
  if (!Array.isArray(items)) throw new Error('Invalid local data');
  for (const item of items) {
    parseLink(item);
    if (typeof item.id !== 'string' || typeof item.title !== 'string'
      || typeof item.thumbnailUrl !== 'string' || typeof item.platform !== 'string'
      || (key === 'downloads'
        ? !item.format || typeof item.format.ext !== 'string' || typeof item.status !== 'string'
        : typeof item.dateAdded !== 'string' || (item.notes !== undefined && typeof item.notes !== 'string'))) {
      throw new Error('Invalid local item');
    }
  }
  return items;
}

export function readSavedLinks(key: 'favorites' | 'downloadLater'): FavoriteItem[] {
  return readCollection(localStorage.getItem(linkKeys[key]), key) as FavoriteItem[];
}

export function exportLinksBackup(): string {
  const data = { version: 1, exportedAt: new Date().toISOString() };
  const lists = Object.fromEntries(collections.map(key => {
    const items = readCollection(localStorage.getItem(linkKeys[key]), key);
    return [key, items.filter(i => !('status' in i) || i.status !== 'queued').map(parseLink)];
  }));
  return JSON.stringify({ ...data, ...lists }, null, 2);
}

function toRecord(link: Link, key: Collection, now: string): DownloadItem | FavoriteItem {
  const common = { ...link, id: crypto.randomUUID(), title: link.title || 'Imported', thumbnailUrl: '' };
  if (key !== 'downloads') return { ...common, dateAdded: now };
  return {
    ...common, status: 'completed', addedAt: now,
    format: { id: '', ext: '', quality: '', sizeEst: '', sizeBytes: 0, codec: '', type: 'video' },
    sizeTotal: 0, sizeDownloaded: 0, progress: 100, speed: 0, eta: 0,
  };
}

interface Change { key: string; before: string | null; after: string | null }

// localStorage não oferece transações entre chaves. Prepara tudo antes de
// gravar e restaura os valores originais se uma escrita falhar por quota.
export function commitChanges(changes: Change[]): void {
  const written: Change[] = [];
  const write = (key: string, value: string | null) => {
    if (value === null) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  };
  try {
    for (const change of changes) {
      write(change.key, change.after);
      written.push(change);
    }
  } catch (error) {
    for (const change of written.reverse()) {
      try { write(change.key, change.before); }
      catch (rollbackError) { console.error('[Storage] rollback', rollbackError); }
    }
    throw error;
  }
}

export function importLinksBackup(json: string) {
  let data: ReturnType<typeof parseBackup>;
  try { data = parseBackup(json); }
  catch { return { imported: 0, duplicates: 0, errors: ['invalid'] }; }

  const changes: Change[] = [];
  const now = new Date().toISOString();
  let imported = 0;
  let duplicates = 0;
  try {
    for (const collection of collections) {
      const links = data[collection];
      if (!links?.length) continue;
      const key = linkKeys[collection];
      const before = localStorage.getItem(key);
      const existing = readCollection(before, collection);
      const seen = new Set(existing.map(item => item.url.trim()));
      const additions = [];
      for (const link of links) {
        if (seen.has(link.url)) { duplicates++; continue; }
        seen.add(link.url);
        additions.push(toRecord(link, collection, now));
      }
      if (!additions.length) continue;
      const merged = collection === 'downloads' ? [...existing, ...additions] : [...additions, ...existing];
      changes.push({ key, before, after: JSON.stringify(merged) });
      imported += additions.length;
    }
    commitChanges(changes);
    return { imported, duplicates, errors: [] };
  } catch {
    return { imported: 0, duplicates, errors: ['storage'] };
  }
}
