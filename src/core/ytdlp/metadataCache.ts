import type { SearchResult } from '../../types';

const TTL_MS = 10 * 60_000;

// Valores prontos são LRU. Uma limpeza invalida também respostas em trânsito,
// sem interromper a operação de quem já está esperando por elas.
class MetadataCache<T> {
  private readonly entries = new Map<string, { at: number; data: T }>();
  private readonly pending = new Map<string, Promise<T>>();

  constructor(private readonly max: number) {}

  get(key: string): T | undefined {
    const hit = this.entries.get(key);
    if (!hit) return;
    this.entries.delete(key);
    if (Date.now() - hit.at >= TTL_MS) return;
    this.entries.set(key, hit);
    return hit.data;
  }

  set(key: string, data: T) {
    this.entries.delete(key);
    this.entries.set(key, { at: Date.now(), data });
    if (this.entries.size > this.max) {
      const oldest = this.entries.keys().next().value;
      if (oldest !== undefined) this.entries.delete(oldest);
    }
  }

  load(key: string, fetcher: () => Promise<T>): Promise<T> {
    const cached = this.get(key);
    if (cached !== undefined) return Promise.resolve(cached);
    const current = this.pending.get(key);
    if (current) return current;
    const request = fetcher().then(data => {
      if (this.pending.get(key) === request) this.set(key, data);
      return data;
    }).finally(() => {
      if (this.pending.get(key) === request) this.pending.delete(key);
    });
    this.pending.set(key, request);
    return request;
  }

  clear() {
    this.entries.clear();
    this.pending.clear();
  }
}

export const probeCache = new MetadataCache<Record<string, unknown>>(10);
export const searchCache = new MetadataCache<SearchResult[]>(20);

export function clearMetadataCache() {
  probeCache.clear();
  searchCache.clear();
}
