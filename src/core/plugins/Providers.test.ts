import { afterEach, describe, expect, it, vi } from 'vitest';
import { DirectFileProvider, GenericProvider, ProviderRegistry, probePlaylistFull } from './Providers';
import { matchPlatformForUrl, PLATFORM_REGISTRY } from './platformConfigs';
import { YtDlpProvider } from './YtDlpProvider';
import { probePlaylistWithAdapter, probeUrlWithAdapter } from '../ytdlp/YtDlpAdapter';

vi.mock('../ytdlp/YtDlpAdapter', () => ({ probeUrlWithAdapter: vi.fn(), probePlaylistWithAdapter: vi.fn() }));
const probe = vi.mocked(probeUrlWithAdapter);
const analyze = (url: string) => ProviderRegistry.getProviderForUrl(url).analyze(url);

afterEach(() => {
  vi.resetAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe('roteamento por URL', () => {
  it('reconhece cada domínio da plataforma e seus subdomínios', () => {
    for (const { id, domains } of PLATFORM_REGISTRY) {
      for (const domain of domains) {
        expect(matchPlatformForUrl('https://' + domain)?.id).toBe(id);
        expect(matchPlatformForUrl('https://M.' + domain.toUpperCase() + ':8443/v')?.id).toBe(id);
        expect(matchPlatformForUrl('https://bad' + domain)?.id).toBe('generic');
      }
    }
  });

  it.each([
    'https://example.org/photo?url=https://youtube.com/cover.jpg',
    'https://youtube.com.example.org/watch?image=poster.png',
    'https://example.org/pic#file.mp4',
    'https://images.unsplash.com.example.org/foo',
  ])('ignora texto fora do domínio e extensão fora do caminho em %s', url => {
    expect(ProviderRegistry.getProviderForUrl(url)).toBeInstanceOf(GenericProvider);
    expect(matchPlatformForUrl(url)?.id).toBe('generic');
  });

  it('reconhece a plataforma da playlist sem usar um campo inexistente no provider', async () => {
    const url = 'https://music.youtube.com/playlist?list=photo';
    expect(ProviderRegistry.getProviderForUrl(url).constructor).toBe(YtDlpProvider);
    vi.mocked(probePlaylistWithAdapter).mockResolvedValue({ entries: [] });
    expect((await probePlaylistFull(url)).platform).toBe('youtube');
  });
});

describe('probe real', () => {
  it.each([
    ['https://example.org/file.MP3?photo=x', { ext: 'mp3' }, 'audio'],
    ['https://example.org/file.webm', { ext: 'webm', vcodec: 'none', acodec: 'opus' }, 'audio'],
    ['https://example.org/file.mp4', { ext: 'mp4' }, 'video'],
    ['https://youtube.com/watch?v=photo', { vcodec: 'none', acodec: 'aac' }, 'audio'],
    ['https://soundcloud.com/watch', { vcodec: 'vp9' }, 'video'],
  ] as const)('usa o probe para %s', async (url, format, type) => {
    probe.mockResolvedValue({ duration: 79, formats: [format] });
    const info = await analyze(url);
    expect(probe).toHaveBeenCalledExactlyOnceWith({ url });
    expect(info).toMatchObject({ type, duration: '01:19', thumbnailUrl: '' });
    expect(info.formats).toHaveLength(1);
  });

  it('filtra formatos inválidos e classifica mídia mista como vídeo', async () => {
    probe.mockResolvedValue({ formats: [
      null, { ext: 'mhtml', vcodec: 'images' }, { format_note: 'storyboard', vcodec: 'images' },
      { vcodec: 'none', acodec: 'none' }, { ext: 'm4a', acodec: 'aac' }, { ext: 'mp4', vcodec: 'avc1' },
    ] });
    const info = await analyze('https://example.org/page');
    expect(info.formats.map(f => f.type)).toEqual(['audio', 'video']);
    expect(info).toMatchObject({ type: 'video', codec: 'avc1', duration: '', thumbnailUrl: '' });
  });

  it('repassa a falha real e rejeita respostas vazias', async () => {
    probe.mockRejectedValueOnce(new Error('probe failed')).mockResolvedValueOnce({});
    await expect(analyze('https://example.org/page')).rejects.toThrow('probe failed');
    await expect(analyze('https://example.org/video.mp4')).rejects.toThrow();
  });
});

describe('imagens diretas sem rede', () => {
  function mockImage() {
    const image = { naturalWidth: 700, naturalHeight: 500, onload: null as (() => void) | null,
      onerror: null as (() => void) | null, removeAttribute: vi.fn() };
    vi.stubGlobal('Image', class { constructor() { return image; } });
    return image;
  }

  it.each(['https://example.org/photo.AVIF?source=test', 'https://images.unsplash.com/id',
    'https://down-br.img.susercontent.com/abc', 'https://picsum.photos/400/200'])('mede %s', async url => {
    const image = mockImage();
    expect(ProviderRegistry.getProviderForUrl(url)).toBeInstanceOf(DirectFileProvider);
    const result = analyze(url);
    image.onload!();
    expect(await result).toMatchObject({ type: 'image', resolution: '700×500', thumbnailUrl: url });
    expect(probe).not.toHaveBeenCalled();
    expect(image.onload).toBeNull();
  });

  it('falha sem inventar dimensões', async () => {
    const image = mockImage();
    const result = analyze('https://example.org/test.jpg');
    image.onerror!();
    await expect(result).rejects.toThrow();
  });

  it('encerra carregamento pendente pelo timeout', async () => {
    vi.useFakeTimers();
    const image = mockImage();
    const result = analyze('https://example.org/test.jpg');
    vi.advanceTimersByTime(15_000);
    await expect(result).rejects.toThrow('Tempo limite');
    expect(image.removeAttribute).toHaveBeenCalledWith('src');
    expect(image.onload).toBeNull();
  });
});
