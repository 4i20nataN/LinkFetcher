import { describe, expect, it } from 'vitest';
import { buildArgsPreview } from './buildArgsPreview';

describe('buildArgsPreview', () => {
  it('only emits --keep-video together with audio extraction', () => {
    const audio = buildArgsPreview({ url: 'https://x/y', audioOnly: true, keepVideo: true });
    expect(audio).toContain('--extract-audio');
    expect(audio).toContain('--keep-video');

    // Sem `--extract-audio` a flag é no-op no yt-dlp: não poluir o preview.
    const video = buildArgsPreview({ url: 'https://x/y', keepVideo: true });
    expect(video).not.toContain('--keep-video');
  });
});

it('keeps both orientations and excludes muxed streams in video-only mode', () => {
  const args = buildArgsPreview({
    url: 'https://example.org/v',
    formatString: 'bv*[height<=720]+ba/b[height<=720]/bv*[width<=720]+ba/b[width<=720]',
    videoOnly: true,
    fpsMax: 30,
  });
  expect(args[args.indexOf('--format') + 1]).toBe('bv[height<=720][fps<=30]/bv[width<=720][fps<=30]');
});
