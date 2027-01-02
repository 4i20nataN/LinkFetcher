const DEFAULT_FORMAT = 'bestvideo+bestaudio/best';

// Os presets usam alternativas de vídeo/áudio separadas por / e +.
// Mesmo contrato de select_format em args.rs, inclusive para vídeos verticais.
function selectFormat(format: string, videoOnly: boolean, fps?: number): string {
  return format.split('/').flatMap(branch => {
    const [video, audio] = branch.split('+', 2);
    const [selector] = video.split('[', 1);
    const isVideo = ['bv', 'bv*', 'bestvideo', 'bestvideo*'].includes(selector);
    if (videoOnly && ['ba', 'bestaudio', 'b', 'best'].includes(selector)) return [];
    let result = videoOnly && isVideo ? 'bv' + video.slice(selector.length) : video;
    if (isVideo && fps && fps > 0 && Number.isFinite(fps) && !video.includes('[fps')) {
      result += `[fps<=${fps}]`;
    }
    if (!videoOnly && audio) result += '+' + audio;
    return result ? [result] : [];
  }).join('/') || 'bv';
}

/** Monta o preview dos args (espelha o spawn real; função pura). */
export function buildArgsPreview(item: {
  url: string;
  formatString?: string;
  audioOnly?: boolean;
  audioFormat?: string;
  audioQuality?: string;
  writeSubs?: boolean;
  writeAutoSubs?: boolean;
  subLangs?: string;
  subFormat?: string;
  embedSubs?: boolean;
  writeThumbnail?: boolean;
  embedThumbnail?: boolean;
  embedMetadata?: boolean;
  mergeOutputFormat?: string;
  restrictFilenames?: boolean;
  noOverwrites?: boolean;
  keepVideo?: boolean;
  concurrentFragments?: number;
  retries?: number;
  customFilename?: string;
  videoOnly?: boolean;
  downloadSections?: string;
  sponsorblockRemove?: string;
  fpsMax?: number;
  bandLimit?: number;
  normalizeAudio?: boolean;
  videoSharpen?: 'none' | 'light' | 'normal' | 'strong';
  videoCodec?: string;
}): string[] {
  const args: string[] = [
    '--no-playlist',
    '--no-warnings',
    '--newline',
    '--progress',
    '--no-mtime',
    '--windows-filenames',
    '--progress-template',
    'download:%(progress._percent_str)s|%(progress._speed_str)s|%(progress._eta_str)s',
  ];

  const finalFormat = selectFormat(
    item.formatString || (item.audioOnly ? 'bestaudio/best' : DEFAULT_FORMAT),
    !!item.videoOnly && !item.audioOnly,
    item.audioOnly ? undefined : item.fpsMax,
  );

  args.push('--format', finalFormat);

  if (item.audioOnly) {
    args.push('--extract-audio');
    if (item.audioFormat) args.push('--audio-format', item.audioFormat);
    if (item.audioQuality) args.push('--audio-quality', item.audioQuality);
  }

  if (item.mergeOutputFormat && !item.audioOnly) args.push('--merge-output-format', item.mergeOutputFormat);

  if (item.writeSubs) args.push('--write-subs');
  if (item.writeAutoSubs) args.push('--write-auto-subs');
  // Sem escrita, --sub-langs/--sub-format são placebo: omite no preview.
  const subsActive = !!(item.writeSubs || item.writeAutoSubs || item.embedSubs);
  if (subsActive) {
    if (item.subLangs) args.push('--sub-langs', item.subLangs);
    if (item.subFormat) args.push('--sub-format', item.subFormat);
  }
  if (item.embedSubs) args.push('--embed-subs');

  if (item.writeThumbnail) args.push('--write-thumbnail');
  if (item.embedThumbnail) args.push('--embed-thumbnail');
  if (item.embedMetadata) args.push('--embed-metadata');

  if (item.restrictFilenames) args.push('--restrict-filenames');
  if (item.noOverwrites) args.push('--no-overwrites');
  // `--keep-video` sem extração de áudio é no-op no yt-dlp.
  if (item.keepVideo && item.audioOnly) args.push('--keep-video');

  if (item.downloadSections) args.push('--download-sections', item.downloadSections);
  if (item.sponsorblockRemove) args.push('--sponsorblock-remove', item.sponsorblockRemove);

  if (item.bandLimit && item.bandLimit > 0) args.push('--limit-rate', `${item.bandLimit}K`);

  if (item.concurrentFragments && item.concurrentFragments > 1) {
    args.push('--concurrent-fragments', String(item.concurrentFragments));
  }

  if (item.retries && item.retries > 0) args.push('--extractor-retries', String(item.retries));

  if (item.videoCodec) args.push('--format-sort', `vcodec:${item.videoCodec}`);

  // Áudio compatível no merge: webm exige opus/vorbis e o sort padrão prefere m4a.
  if (!item.audioOnly && item.mergeOutputFormat === 'webm') {
    args.push('--format-sort', 'aext:opus');
  }

  const ffmpegPpaArgs: string[] = [];
  if (item.normalizeAudio) ffmpegPpaArgs.push('-af', 'loudnorm=I=-16:TP=-1.5:LRA=11');
  if (item.videoSharpen && item.videoSharpen !== 'none') {
    const sharpMap = { light: '3:3:0.5', normal: '5:5:1.0', strong: '7:7:1.5' };
    ffmpegPpaArgs.push('-vf', `unsharp=${sharpMap[item.videoSharpen]}`);
  }
  if (ffmpegPpaArgs.length > 0) args.push('--ppa', `ffmpeg:${ffmpegPpaArgs.join(' ')}`);

  const sanitizeFilename = (name: string, strict = false): string => {
    let s = name;
    s = s.replace(/(\d{1,2}):(\d{2}):(\d{2})/g, '$1h$2m$3s');
    s = s.replace(/(\d{1,2}):(\d{2})/g, '$1m$2s');
    s = s.replace(/(\d{1,4})\/(\d{1,2})\/(\d{1,4})/g, '$1-$2-$3');
    s = s.replace(/[:\\|*?<>"]/g, '_');
    s = s.replace(/\//g, '-');
    s = s.replace(/\\/g, '_');
    if (strict) {
      s = s.replace(/[^a-zA-Z0-9_.\-]/g, '_');
      s = s.replace(/_+/g, '_').replace(/^_|_$/g, '');
    }
    return s;
  };

  const safeName = item.customFilename
    ? sanitizeFilename(item.customFilename, item.restrictFilenames)
    : '';
  const outputTemplate = safeName ? `${safeName}.%(ext)s` : '%(title)s.%(ext)s';
  args.push('-o', outputTemplate);

  // Espelho de args.rs (S11): separador anti-flag antes da URL posicional.
  args.push('--', item.url);
  return args;
}
