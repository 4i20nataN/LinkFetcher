import { afterEach, describe, expect, it, vi } from 'vitest';
import { clearMetadataCache, probeCache, searchCache } from './metadataCache';

afterEach(() => {
  clearMetadataCache();
  vi.useRealTimers();
});

describe('metadata cache', () => {
  it('shares in-flight work and retries after failures', async () => {
    const load = vi.fn().mockRejectedValueOnce(new Error('offline')).mockResolvedValue({ id: 1 });
    const first = probeCache.load('a', load);
    expect(probeCache.load('a', load)).toBe(first);
    await expect(first).rejects.toThrow('offline');
    await probeCache.load('a', load);
    expect(await probeCache.load('a', load)).toEqual({ id: 1 });
    expect(load).toHaveBeenCalledTimes(2);
  });

  it('cannot repopulate cleared metadata with a stale in-flight request', async () => {
    searchCache.set('a', []);
    const stale = probeCache.load('a', async () => ({ id: 1 }));
    clearMetadataCache();
    await stale;
    expect(searchCache.get('a')).toBeUndefined();
    expect(probeCache.get('a')).toBeUndefined();
  });

  it('expires and evicts the least recently used entry', () => {
    vi.useFakeTimers();
    for (let i = 0; i < 10; i++) probeCache.set(String(i), { i });
    expect(probeCache.get('0')).toBeDefined();
    probeCache.set('10', {});
    expect(probeCache.get('1')).toBeUndefined();
    vi.advanceTimersByTime(600_000);
    expect(probeCache.get('10')).toBeUndefined();
  });
});
