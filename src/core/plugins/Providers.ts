import type { MediaInfo, PlatformId, PlaylistInfo, PlaylistItem } from '../../types';
import type { MediaProvider } from './MediaProvider';
import { probePlaylistWithAdapter } from '../ytdlp/YtDlpAdapter';
import { directMediaType } from './probeShared';
import { pickEntryThumbnail } from '../ytdlp/playlistUtils';
import { matchesHost, matchPlatformForUrl, PLATFORM_REGISTRY } from './platformConfigs';
import { YtDlpProvider } from './YtDlpProvider';

const imageHosts = ['img.susercontent.com', 'images.unsplash.com', 'picsum.photos', 'i.imgur.com'];
const imagePath = /\.(?:webp|png|jpe?g|gif|bmp|svg|avif|tiff?|heic)$/i;

function isImage(url: URL) {
  if (url.protocol !== 'http:' && url.protocol !== 'https:') return false;
  if (imagePath.test(url.pathname)) return true;
  const host = url.hostname.replace(/\.$/, '');
  return !directMediaType(url.pathname) && imageHosts.some(domain => matchesHost(host, domain));
}

function measureImage(url: string): Promise<string> {
  return new Promise((resolve, reject) => {
    const image = new Image();
    const cleanup = () => {
      clearTimeout(timer);
      image.onload = image.onerror = null;
    };
    const timer = setTimeout(() => {
      cleanup();
      image.removeAttribute('src');
      reject(new Error('Tempo limite ao carregar a imagem.'));
    }, 15_000);
    image.referrerPolicy = 'no-referrer';
    image.onload = () => {
      cleanup();
      if (image.naturalWidth && image.naturalHeight) resolve(`${image.naturalWidth}×${image.naturalHeight}`);
      else reject(new Error('Imagem sem dimensões válidas.'));
    };
    image.onerror = () => {
      cleanup();
      reject(new Error('Não foi possível carregar a imagem.'));
    };
    image.src = url;
  });
}

// Arquivos de áudio e vídeo usam o mesmo probe real das páginas web.
export class DirectFileProvider extends YtDlpProvider {
  name = 'Arquivo Direto';

  canHandle(url: string) {
    try {
      const parsed = new URL(url);
      return isImage(parsed) || (['https:', 'http:'].includes(parsed.protocol) && !!directMediaType(parsed.pathname));
    } catch {
      return false;
    }
  }

  async analyze(url: string): Promise<MediaInfo> {
    const parsed = new URL(url);
    if (!isImage(parsed)) return super.analyze(url);
    const resolution = await measureImage(url);
    let title = parsed.pathname.split('/').pop() || parsed.hostname;
    try { title = decodeURIComponent(title); } catch { /* mantém o segmento original */ }
    return {
      id: crypto.randomUUID(),
      title,
      author: parsed.hostname,
      channel: parsed.hostname,
      duration: '',
      durationSeconds: 0,
      resolution,
      sizeEst: 'N/A',
      formats: [
        { id: 'dir_img_orig', ext: 'png', quality: 'Formato PNG', sizeEst: 'N/A', sizeBytes: 0, codec: 'png', type: 'image' },
        { id: 'dir_img_webp', ext: 'webp', quality: 'Formato WebP', sizeEst: 'N/A', sizeBytes: 0, codec: 'webp', type: 'image' },
        { id: 'dir_img_jpg', ext: 'jpg', quality: 'Formato JPEG', sizeEst: 'N/A', sizeBytes: 0, codec: 'jpeg', type: 'image' },
      ],
      codec: '',
      type: 'image',
      platform: matchPlatformForUrl(url)?.id ?? 'generic',
      originalUrl: url,
      thumbnailUrl: url,
      status: 'success',
    };
  }
}

export class GenericProvider extends YtDlpProvider {
  name = 'Link Web Genérico';

  canHandle(_url: string) {
    return true;
  }
}

export class ProviderRegistry {
  private static providers: MediaProvider[] = [
    new DirectFileProvider(),
    new YtDlpProvider(),
  ];

  private static fallback = new GenericProvider();

  static getProviderForUrl(url: string): MediaProvider {
    for (const p of this.providers) {
      if (p.canHandle(url)) {
        return p;
      }
    }
    return this.fallback;
  }

  /** Metadados de exibição (nome/ícone/cor): fonte única é o PLATFORM_REGISTRY. */
  static getPlatformConfig(id: PlatformId) {
    const found = PLATFORM_REGISTRY.find((p) => p.id === id)
      ?? PLATFORM_REGISTRY.find((p) => p.id === 'generic')!;
    return { name: found.name, icon: found.icon, color: found.color, domains: [...found.domains] };
  }
}

/** Sonda a playlist e devolve o preview estruturado. */
export async function probePlaylistFull(
  url: string,
  options?: { proxy?: string }
): Promise<PlaylistInfo> {
  const result = await probePlaylistWithAdapter({ url, ...options });

  const platform = matchPlatformForUrl(url)?.id ?? 'generic';

  const entries: Record<string, unknown>[] = result.entries || [];
  const items: PlaylistItem[] = entries.map((entry, idx) => ({
    id: (entry.id as string) || `pl_${idx}`,
    title: (entry.title as string) || `Item ${idx + 1}`,
    url: (entry.url as string) || (entry.webpage_url as string) || url,
    thumbnailUrl: pickEntryThumbnail(entry),
    duration: (entry.duration as number) || undefined,
    index: (entry.playlist_index as number) || idx + 1,
    uploader: ((entry.uploader as string) || (entry.channel as string)) || undefined,
    views: (entry.view_count as number) ?? undefined,
  }));

  return {
    id: `playlist_${Date.now()}`,
    title: result.title || 'Playlist',
    description: undefined,
    thumbnailUrl: items[0]?.thumbnailUrl || '',
    itemCount: result.playlist_count || items.length,
    totalDuration: items.reduce((sum, item) => sum + (item.duration || 0), 0) || undefined,
    platform,
    url,
    items,
    channel: items[0]?.uploader,
  };
}
