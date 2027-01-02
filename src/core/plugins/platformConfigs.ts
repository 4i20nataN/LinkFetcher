import type { PlatformId } from '../../types';

export interface PlatformConfig {
  id: PlatformId;
  name: string;
  icon: string;
  color: string;
  /** Domínios aceitos, incluindo seus subdomínios. */
  domains: string[];
}

export const PLATFORM_REGISTRY: PlatformConfig[] = [
  {
    id: 'youtube',
    name: 'YouTube',
    icon: 'Youtube',
    color: 'bg-red-600 text-white',
    domains: ['youtube.com', 'youtu.be', 'youtube-nocookie.com'],
  },
  {
    id: 'tiktok',
    name: 'TikTok',
    icon: 'Tv',
    color: 'bg-neutral-900 text-white border border-neutral-700',
    domains: ['tiktok.com'],
  },
  {
    id: 'instagram',
    name: 'Instagram',
    icon: 'Instagram',
    color: 'bg-gradient-to-tr from-yellow-500 via-pink-500 to-purple-600 text-white',
    domains: ['instagram.com'],
  },
  {
    id: 'facebook',
    name: 'Facebook',
    icon: 'Facebook',
    color: 'bg-blue-600 text-white',
    domains: ['facebook.com', 'fb.watch', 'fb.com'],
  },
  {
    id: 'x',
    name: 'X / Twitter',
    icon: 'Twitter',
    color: 'bg-black text-white border border-neutral-800',
    domains: ['x.com', 'twitter.com'],
  },
  {
    id: 'reddit',
    name: 'Reddit',
    icon: 'MessageSquare',
    color: 'bg-orange-600 text-white',
    domains: ['reddit.com', 'redd.it'],
  },
  {
    id: 'soundcloud',
    name: 'SoundCloud',
    icon: 'Music',
    color: 'bg-orange-500 text-white',
    domains: ['soundcloud.com'],
  },
  {
    id: 'spotify',
    name: 'Spotify',
    icon: 'Disc',
    color: 'bg-emerald-500 text-black',
    domains: ['spotify.com'],
  },
  {
    id: 'twitch',
    name: 'Twitch',
    icon: 'Twitch',
    color: 'bg-purple-600 text-white',
    domains: ['twitch.tv'],
  },
  {
    id: 'pinterest',
    name: 'Pinterest',
    icon: 'Image',
    color: 'bg-red-700 text-white',
    domains: ['pinterest.com', 'pin.it'],
  },
  {
    id: 'threads',
    name: 'Threads',
    icon: 'Hash',
    color: 'bg-zinc-900 text-white',
    domains: ['threads.net', 'threads.com'],
  },
  {
    id: 'vimeo',
    name: 'Vimeo',
    icon: 'Video',
    color: 'bg-sky-500 text-white',
    domains: ['vimeo.com'],
  },
  {
    id: 'generic',
    name: 'Web Link / File',
    icon: 'Globe',
    color: 'bg-zinc-600 text-white',
    domains: [],
  },
];

export function matchesHost(host: string, domain: string): boolean {
  return host === domain || host.endsWith('.' + domain);
}

export function matchPlatformForUrl(url: string): PlatformConfig | null {
  try {
    const parsed = new URL(url);
    if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') return null;
    const host = parsed.hostname.replace(/\.$/, '');
    return PLATFORM_REGISTRY.find(p => p.domains.some(domain => matchesHost(host, domain)))
      ?? PLATFORM_REGISTRY.find(p => p.id === 'generic') ?? null;
  } catch {
    return null;
  }
}
