import { DownloadItem, MediaInfo, MediaFormat, AppSettings, PlatformId, DEFAULT_SETTINGS } from '../../types';
import type { FormatOptions } from '../../features/downloads/FormatOptions';
import {
  formatActivityMessage,
  parseIpcNumber,
  progressEventSignature,
  progressShowsMovement,
  shouldNotifyProgress,
  smoothSpeed,
  withRateLimitHint,
} from './progress';

type EngineListener = (items: DownloadItem[]) => void;

// Quality label → height string for yt-dlp
function extractQualityHeight(qualityLabel: string): string {  if (qualityLabel.includes('2160') || qualityLabel.includes('4K')) return '2160';
  if (qualityLabel.includes('1440')) return '1440';
  if (qualityLabel.includes('1080')) return '1080';
  if (qualityLabel.includes('720')) return '720';
  if (qualityLabel.includes('480')) return '480';
  if (qualityLabel.includes('360')) return '360';
  if (qualityLabel.includes('240')) return '240';
  return '1080'; // safe default
}

// Platforms that support real yt-dlp extraction
const YT_DLP_PLATFORMS = new Set([
  'youtube', 'tiktok', 'instagram', 'facebook', 'x', 'reddit', 'soundcloud', 'twitch', 'vimeo'
]);

// Chaves de persistência da fila/histórico. `.corrupt` guarda o payload ilegível
// (com timestamp) e `.bak` é o backup rotativo pré-gravação — nenhum overwrite
// apaga dados sem antes existir cópia recuperável.
const ITEMS_KEY = 'universal_downloader_items';
const ITEMS_BAK_KEY = 'universal_downloader_items.bak';
const ITEMS_CORRUPT_KEY = 'universal_downloader_items.corrupt';

// Contêiner efetivo do item — mesma regra usada no sufixo de repetidos.
const outContainerOf = (audioOnly?: boolean, audioFormat?: string, mergeFmt?: string, ext?: string) =>
  audioOnly ? (audioFormat || 'mp3') : (mergeFmt || ext || '');

// Base do nome de família sem o sufixo (N) que o engine acrescenta a repetidos.
const familyBaseOf = (name?: string) =>
  ((name && name.trim()) || '%(title)s').replace(/ \(\d+\)$/, '');

type DownloadRequest = {
  media: MediaInfo;
  format: MediaFormat;
  formatOptions?: FormatOptions | null;
};

type ItemListener = (item: DownloadItem) => void;

class DownloadEngineClass {
  private items: DownloadItem[] = [];
  private listeners: Set<EngineListener> = new Set();
  private itemListeners: Map<string, Set<ItemListener>> = new Map();

  // Kill nativo por download. `cleanup` explícito: `true` = cancela e apaga
  // o .part; `false` = pausa e preserva p/ resume. Quem chama decide.
  private attempts = new Map<string, symbol>();
  private pendingNative = new Map<string, Promise<void>>();

  // O processo, o cancelamento e a limpeza compartilham o id no Rust.
  // Uma nova tentativa só pode usá-lo quando todos os anteriores terminarem.
  private trackNative(id: string, command: Promise<unknown>) {
    const pending = Promise.allSettled([this.pendingNative.get(id), command]).then(() => {
      if (this.pendingNative.get(id) === pending) this.pendingNative.delete(id);
    });
    this.pendingNative.set(id, pending);
  }

  private cancelFns = new Map<string, (cleanup: boolean) => void>();
  // Último notify de progresso por download (throttle de renders, ms).
  private lastProgressNotify = new Map<string, number>();
  // Último evento por download (base do reconcile pós-background).
  private lastEventAt = new Map<string, number>();
  // Assinatura do último evento aplicado: o transporte é duplo e a duplicata
  // não muda nada visível — descarta.
  private lastEventSig = new Map<string, string>();
  // Unlisten do `listen('yt-dlp-progress')` por download (soltar no settle).
  private unlistenFns = new Map<string, () => void>();
  // Poll de segurança por download (só Android, 1x/s, request/response).
  // Mata no settle.
  private pollTimers = new Map<string, ReturnType<typeof setInterval>>();

  private stopPoll(id: string) {
    const t = this.pollTimers.get(id);
    if (t !== undefined) {
      clearInterval(t);
      this.pollTimers.delete(id);
    }
  }

  // Fonte única de defaults (tipos/settings.ts): engine nasce idêntica ao
  // Storage e o SettingsSync hidrata em seguida — sem divergência silenciosa.
  private settings: AppSettings = { ...DEFAULT_SETTINGS };

  // Guarda de integridade da persistência (FIX 1/2): parse do key principal
  // falhou no boot — a primeira escrita seguinte DEVE copiar o valor cru para
  // `.bak` antes de sobrescrever (nunca clobber silencioso).
  private corruptBackupPending = false;
  // Contador para o backup rotativo pré-gravação (1x a cada N escritas).
  private writesSinceBackup = 0;

  constructor() {
    this.loadState();
    this.reconcileUnfinished().catch(() => {});
  }

  // Cura pós-kill: pausado/fila com arquivo final em disco vira concluído
  // sem baixar de novo. Fora: pós-processamento ffmpeg (corte, extração,
  // merge, embed, SponsorBlock, filtros) — ali um parcial existiria como
  // "completo", então esses retomam o download normal.
  private hasPostProcessing(item: DownloadItem): boolean {
    if (item.audioOnly || item.mergeOutputFormat) return true;
    if (item.embedThumbnail || item.embedSubs || item.embedMetadata) return true;
    if (item.downloadSections) return true;
    if (item.sponsorblockRemove) return true;
    if (item.normalizeAudio) return true;
    if (item.videoSharpen && item.videoSharpen !== 'none') return true;
    return false;
  }

  private markHealed(id: string, path: string, size: number): boolean {
    const live = this.items.find(i => i.id === id);
    if (!live || !['paused', 'queued', 'downloading'].includes(live.status)) return false;
    live.status = 'completed';
    live.progress = 100;
    live.processing = false;
    live.speed = 0;
    live.eta = 0;
    live.activity = undefined;
    // Fallback pode eleger o final renomeado (merge trocou o container):
    // persiste o eleito p/ abrir pasta/stats usarem o caminho real.
    live.filePath = path;
    live.sizeDownloaded = size;
    live.sizeTotal = Math.max(live.sizeTotal || 0, size);
    live.finishedAt = new Date().toISOString();
    this.touch(live.id);
    this.notify(true);
    return true;
  }

  private async completeFromDiskIfPresent(item: DownloadItem, attempt?: symbol): Promise<boolean> {
    if (!item.filePath) return false;
    try {
      const { invoke } = await import('@tauri-apps/api/core');
      const st = await invoke<{ exists: boolean; size: number }>('fs_file_stat', { path: item.filePath });
      if (this.attempts.get(item.id) !== attempt) return false;
      if (st?.exists && st.size > 0) {
        // Caminho exato: só cura sem pós-processamento — ali um parcial
        // (merge/recode interrompido) existiria como "completo".
        if (this.hasPostProcessing(item)) return false;
        return this.markHealed(item.id, item.filePath, st.size);
      }
      // Fallback: `destination` obsoleto (merge trocou o container, retry
      // renomeou). Elege o final pelo mesmo radical no diretório.
      const el = await invoke<{ path: string; size: number; hasPart: boolean } | null>(
        'fs_elect_finished', { hintPath: item.filePath });
      if (this.attempts.get(item.id) !== attempt) return false;
      if (!el?.path || !(el.size > 0) || el.hasPart) return false;
      if (this.hasPostProcessing(item)) {
        // Pós-processado: só com prova positiva (tamanho >= total conhecido)
        // e sem parcial em voo. Recorte entrega arquivo MENOR que o total —
        // nunca cura aqui, retoma o download normal.
        const live = this.items.find(i => i.id === item.id);
        if (!live || !(live.sizeTotal > 0) || el.size < live.sizeTotal) return false;
      }
      return this.markHealed(item.id, el.path, el.size);
    } catch {
      return false;
    }
  }

  // Boot: itens que o kill interrompeu com arquivo pronto já abrem verdes.
  // Serial e best-effort; quem falhar aqui cura no resume (startDownload).
  // Pública p/ o botão de verificação da lista (retorna quantos curou).
  async reconcileUnfinished(): Promise<number> {
    const isAndroid = typeof navigator !== 'undefined' && /Android/i.test(navigator.userAgent);
    let healed = 0;
    if (isAndroid) {
      const pending = this.items.filter(i => i.status === 'paused' || i.status === 'queued');
      if (pending.length > 0) {
        try {
          const { invoke } = await import('@tauri-apps/api/core');
          for (const item of pending) {
            try {
              const st: any = await invoke('ytdlp_job_state', { id: item.id });
              if (st?.state === 'finished' && st.ok && st.filePath) {
                const idx = this.items.findIndex(x => x.id === item.id);
                if (idx >= 0 && (this.items[idx].status === 'paused' || this.items[idx].status === 'queued')) {
                  this.items[idx] = {
                    ...this.items[idx],
                    status: 'completed',
                    progress: 100,
                    processing: false,
                    filePath: st.filePath,
                    publicUri: st.publicUri ?? this.items[idx].publicUri,
                    subWarning: st.subWarning ?? this.items[idx].subWarning,
                    sizeTotal: st.size > 0 ? st.size : this.items[idx].sizeTotal,
                    sizeDownloaded: st.size > 0 ? st.size : this.items[idx].sizeDownloaded,
                    finishedAt: new Date().toISOString(),
                  };
                  healed++;
                }
              }
            } catch { /* melhor esforço */ }
          }
          if (healed > 0) this.notify();
        } catch { /* melhor esforço */ }
      }
    }
    const cands = this.items.filter(i =>
      (i.status === 'paused' || i.status === 'queued') && !!i.filePath);
    for (const c of cands) {
      if (await this.completeFromDiskIfPresent(c)) healed++;
    }
    this.processQueue();
    return healed;
  }

  setSettings(newSettings: AppSettings) {
    this.settings = newSettings;
    this.processQueue();
  }

  // Parse defensivo do payload persistido: null quando ausente/ilegível/não
  // array — o chamador decide entre usar, restaurar do backup ou descartar.
  private parseItemsList(raw: string | null): DownloadItem[] | null {
    if (!raw) return null;
    try {
      const parsed = JSON.parse(raw);
      if (!Array.isArray(parsed)) return null;
      return parsed.map(item => {
        // `processing`/`activity` são transientes — nunca sobrevivem reload.
        // Reset in-progress downloads to queued on reload
        if (item.status === 'downloading') {
          return { ...item, status: 'paused', speed: 0, eta: 0, processing: false, activity: undefined };
        }
        return { ...item, processing: false, activity: undefined };
      });
    } catch {
      return null;
    }
  }

  private loadState() {
    if (typeof localStorage === 'undefined') return;
    try {
      const raw = localStorage.getItem(ITEMS_KEY);
      if (!raw) return;
      const parsed = this.parseItemsList(raw);
      if (parsed) {
        this.items = parsed;
        return;
      }
      // Payload corrupto: NUNCA deixar a próxima gravação sobrescrevê-lo sem
      // cópia. (1) snapshot timestampado em `.corrupt` (uma vez — o primeiro
      // incidente vence), (2) flag que força o backup pré-gravação, (3) repair
      // path: restaura do `.bak` periódico quando ele parseia.
      this.corruptBackupPending = true;
      this.writesSinceBackup = 0;
      try {
        if (!localStorage.getItem(ITEMS_CORRUPT_KEY)) {
          localStorage.setItem(ITEMS_CORRUPT_KEY, JSON.stringify({
            corruptedAt: new Date().toISOString(),
            raw,
          }));
        }
      } catch { /* quota cheia: a flag acima ainda força o `.bak` antes do overwrite */ }
      const fromBak = this.parseItemsList(localStorage.getItem(ITEMS_BAK_KEY));
      if (fromBak) this.items = fromBak;
    } catch (e) {
      console.error('Error loading engine state', e);
      this.items = [];
    }
  }

  // localStorage do WebView é ~5MB: persiste no máx. 300 concluídos.
  // Ativos (queued/downloading/paused) nunca são cortados.
  private static readonly MAX_PERSISTED_FINISHED = 300;

  // Progresso notifica até 4x/s: persiste no máx. 1x/2s em atividade;
  // transições de estado forçam persistência.
  private static readonly PERSIST_THROTTLE_MS = 2000;
  private lastPersistedAt = 0;
  // Backup pré-gravação: no máximo 1x a cada N escritas (custo amortizado,
  // não dobra o custo de cada save).
  private static readonly BACKUP_EVERY_N_WRITES = 10;

  private saveState(force = false) {
    const now = Date.now();
    if (!force && now - this.lastPersistedAt < DownloadEngineClass.PERSIST_THROTTLE_MS) return;
    this.lastPersistedAt = now;
    try {
      // Backup ANTES do overwrite: forçado quando o key atual está corrupto
      // (repair do FIX 1) ou a cada N escritas (rotativo, um único `.bak`).
      const backupNow = this.corruptBackupPending
        || ++this.writesSinceBackup >= DownloadEngineClass.BACKUP_EVERY_N_WRITES;
      if (backupNow) {
        this.corruptBackupPending = false;
        this.writesSinceBackup = 0;
        try {
          const prev = localStorage.getItem(ITEMS_KEY);
          if (prev) localStorage.setItem(ITEMS_BAK_KEY, prev);
        } catch { /* backup best-effort: nunca bloqueia a gravação principal */ }
      }
      // Uma passada só (antes: dois filters completos sobre a lista).
      const active: DownloadItem[] = [];
      const finished: DownloadItem[] = [];
      for (const i of this.items) {
        if (i.status === 'queued' || i.status === 'downloading' || i.status === 'paused') active.push(i);
        else finished.push(i);
      }
      const slim = (list: DownloadItem[]) => list.map(({ activity: _a, ...rest }) => rest);
      // Quota do WebView (~5MB, dividida com o resto do app): após uso forte
      // (playlist de 1300+ faixas) o payload pode estourar. Degrada o
      // histórico de concluídos em vez de perder tudo — ativos nunca cortam.
      const caps = [DownloadEngineClass.MAX_PERSISTED_FINISHED, 100, 30, 0];
      for (let k = 0; k < caps.length; k++) {
        try {
          const toPersist = [...active, ...finished.slice(0, caps[k])];
          localStorage.setItem(ITEMS_KEY, JSON.stringify(slim(toPersist)));
          return;
        } catch (e) {
          if (k === caps.length - 1) throw e;
        }
      }
    } catch (e) {
      console.error('Error saving engine state', e);
    }
  }

  getItems(): DownloadItem[] {
    // O armazenamento usa unshift (mais recente primeiro). Só as posições
    // da fila são exibidas em FIFO, na mesma ordem usada pelo agendador.
    const queued = this.items.filter(i => i.status === 'queued');
    return this.items.map(i => i.status === 'queued' ? queued.pop()! : i);
  }

  addListener(listener: EngineListener) {
    this.listeners.add(listener);
    listener(this.getItems());
  }

  removeListener(listener: EngineListener) {
    this.listeners.delete(listener);
  }

  subscribeItem(id: string, listener: ItemListener) {
    let set = this.itemListeners.get(id);
    if (!set) {
      set = new Set();
      this.itemListeners.set(id, set);
    }
    set.add(listener);
    const current = this.items.find(i => i.id === id);
    if (current) listener(current);
  }

  unsubscribeItem(id: string, listener: ItemListener) {
    const set = this.itemListeners.get(id);
    if (!set) return;
    set.delete(listener);
    if (set.size === 0) this.itemListeners.delete(id);
  }

  private notifyItem(id: string) {
    const set = this.itemListeners.get(id);
    if (!set || set.size === 0) return;
    const item = this.items.find(i => i.id === id);
    if (item) set.forEach(cb => cb(item));
  }

  private notify(persist = true) {
    const current = this.getItems();
    this.listeners.forEach(l => l(current));
    this.saveState(persist);
  }

  // Troca a ref do item (update imutável): o memo dos cards compara por
  // identidade — sem isso cada tick re-renderiza a lista inteira.
  private touch(id: string) {
    const i = this.items.findIndex(x => x.id === id);
    if (i >= 0) this.items[i] = { ...this.items[i] };
  }

  // Chave da "família" que ganha sufixo (N) em repetidos: url + playlist +
  // contêiner de saída + base do nome. Idêntica ao predicado do loop antigo.
  private familyKey(url: string, playlistName: string | undefined, container: string, base: string): string {
    return `${url}\u0000${playlistName || ''}\u0000${container}\u0000${base}`;
  }

  // Conta os repetidos da família em UMA passada (antes: filter+length).
  private countSameFamily(
    media: MediaInfo, formatOptions: FormatOptions | null | undefined,
    container: string, base: string,
  ): number {
    const plKey = formatOptions?.playlistName || '';
    let count = 0;
    for (const item of this.items) {
      if (item.url === media.originalUrl
        && (item.playlistName || '') === plKey
        && outContainerOf(item.audioOnly, item.audioFormat, item.mergeOutputFormat, item.format.ext) === container
        && familyBaseOf(item.customFilename) === base) count++;
    }
    return count;
  }

  private buildDownloadItem(
    req: DownloadRequest,
    sameCount: number,
    newBase: string,
    addedAt: string,
  ): DownloadItem {
    const { media, format, formatOptions } = req;
    let customFilename = formatOptions?.customFilename;
    if (sameCount > 0) {
      customFilename = `${newBase} (${sameCount})`;
    }

    // Use probe size if available; real file size will be updated via OS-native
    // stat after download + FFmpeg merge completes (see complete handlers below).
    const sizeTotal = format.sizeBytes > 0 ? format.sizeBytes : 0;

    return {
      id: `dl_${Date.now()}_${Math.floor(Math.random() * 10000)}`,
      title: media.title,
      thumbnailUrl: media.thumbnailUrl,
      platform: media.platform,
      format,
      formatString: formatOptions?.audioOnly ? 'bestaudio/best' : formatOptions?.format,
      audioOnly: formatOptions?.audioOnly,
      audioFormat: formatOptions?.audioFormat,
      audioQuality: formatOptions?.audioQuality,
      writeSubs: formatOptions?.writeSubs,
      writeAutoSubs: formatOptions?.writeAutoSubs,
      subLangs: formatOptions?.subLangs,
      subFormat: formatOptions?.subFormat,
      embedSubs: formatOptions?.embedSubs,
      writeThumbnail: formatOptions?.writeThumbnail,
      embedThumbnail: formatOptions?.embedThumbnail,
      embedMetadata: formatOptions?.embedMetadata,
      mergeOutputFormat: formatOptions?.videoFormat || undefined,
      concurrentFragments: formatOptions?.concurrentFragments,
      retries: formatOptions?.retries,
      restrictFilenames: formatOptions?.restrictFilenames,
      noOverwrites: formatOptions?.noOverwrites,
      keepVideo: formatOptions?.keepVideo,
      videoOnly: formatOptions?.videoOnly,
      downloadSections: formatOptions?.downloadSections,
      sponsorblockRemove: formatOptions?.sponsorblockRemove,
      fpsMax: formatOptions?.fpsMax,
      bandLimit: formatOptions?.bandLimit,
      videoCodec: formatOptions?.videoCodec,
      customFilename,
      playlistName: formatOptions?.playlistName,
      normalizeAudio: formatOptions?.normalizeAudio,
      videoSharpen: formatOptions?.videoSharpen,
      imageSource: (format.type === 'image' && /\.(jpe?g|png|gif|webp|bmp|tiff?|svg|heic|avif)(\?|$)/i.test(media.originalUrl))
        ? 'user-link'
        : undefined,
      sizeTotal,
      sizeDownloaded: 0,
      progress: 0,
      durationSeconds: media.durationSeconds > 0 ? media.durationSeconds : undefined,
      speed: 0,
      eta: 0,
      status: 'queued',
      addedAt,
      url: media.originalUrl,
    };
  }

  addDownload(media: MediaInfo, format: MediaFormat, formatOptions?: FormatOptions | null) {
    // Repetidos permitidos com sufixo (1), (2)...: evita sobrescrever o
    // arquivo no disco e dois processos brigando pelo mesmo .part.
    const newContainer = outContainerOf(
      formatOptions?.audioOnly, formatOptions?.audioFormat,
      formatOptions?.videoFormat, format.ext,
    );
    const newBase = familyBaseOf(formatOptions?.customFilename);
    const sameCount = this.countSameFamily(media, formatOptions, newContainer, newBase);

    const newItem = this.buildDownloadItem(
      { media, format, formatOptions }, sameCount, newBase,
      new Date().toISOString(),
    );

    this.items.unshift(newItem);
    this.notify();
    this.processQueue();
  }

  // Enfileiramento em lote (playlist grande): o loop de addDownload custava
  // O(n) de contagem + save completo + processQueue POR item (O(n²)). Aqui:
  // contagem de repetidos pré-computada uma vez, append do lote, um único
  // notify + uma única gravação. Mesma semântica de sufixo/ordem/fila do
  // loop unitário (cada unshift invertia o lote — aqui inverte uma vez).
  addMany(requests: DownloadRequest[]): void {
    if (requests.length === 0) return;

    // Tally das famílias já presentes: uma passada sobre o estado atual.
    const counts = new Map<string, number>();
    for (const item of this.items) {
      const k = this.familyKey(
        item.url, item.playlistName,
        outContainerOf(item.audioOnly, item.audioFormat, item.mergeOutputFormat, item.format.ext),
        familyBaseOf(item.customFilename),
      );
      counts.set(k, (counts.get(k) || 0) + 1);
    }

    const added: DownloadItem[] = [];
    // addedAt monotônico dentro do lote: preserva a prioridade de início do
    // loop antigo (FIFO) mesmo quando várias entradas caem no mesmo ms.
    let lastMs = 0;
    for (const req of requests) {
      const { media, format, formatOptions } = req;
      const container = outContainerOf(
        formatOptions?.audioOnly, formatOptions?.audioFormat,
        formatOptions?.videoFormat, format.ext,
      );
      const base = familyBaseOf(formatOptions?.customFilename);
      const k = this.familyKey(media.originalUrl, formatOptions?.playlistName, container, base);
      const sameCount = counts.get(k) || 0;
      counts.set(k, sameCount + 1);
      const now = Date.now();
      const ms = now > lastMs ? now : lastMs + 1;
      lastMs = ms;
      added.push(this.buildDownloadItem(req, sameCount, base, new Date(ms).toISOString()));
    }

    // `[...reversed, ...items]` == N unshifts em sequência (ordem visível idêntica).
    this.items = [...added.reverse(), ...this.items];
    this.notify();
    this.processQueue();
  }

  pauseDownload(id: string, advanceQueue = true) {
    this.stopDownloads(false, id, advanceQueue);
  }

  // Sem id, transiciona todo o lote em uma passada. Somente o encerramento
  // nativo é individual. Pausar a fila também bloqueia os itens em espera.
  private stopDownloads(cancel: boolean, id?: string, advanceQueue = false) {
    let changed = false;
    for (let index = 0; index < this.items.length; index++) {
      const item = this.items[index];
      if (id !== undefined && item.id !== id) continue;
      if (item.status !== 'downloading' && item.status !== 'queued'
        && !(cancel && item.status === 'paused')) continue;
      changed = true;
      this.items[index] = {
        ...item,
        status: cancel ? 'cancelled' : 'paused',
        speed: 0, eta: 0, processing: false, activity: undefined,
      };
      const preparing = this.attempts.delete(item.id);
      const kill = this.cancelFns.get(item.id);
      if (kill) {
        try { kill(cancel); } catch {}
        this.cancelFns.delete(item.id);
      } else if (!preparing && item.status === 'downloading') {
        this.forceNativeCancel(item.id, cancel, item.title);
      }
      this.stopPoll(item.id);
      this.unlistenFns.get(item.id)?.();
      this.unlistenFns.delete(item.id);
      this.lastProgressNotify.delete(item.id);
      this.lastEventSig.delete(item.id);
      this.lastEventAt.delete(item.id);
      if (cancel && (item.filePath || item.status === 'downloading' || item.sizeDownloaded > 0)) {
        this.fireCleanup(item.id, item.filePath);
      }
      if (id !== undefined) break;
    }
    if (!changed) return;
    this.notify();
    if (advanceQueue) this.processQueue();
  }

  resumeDownload(id: string) {
    const item = this.items.find(i => i.id === id);
    if (!item || item.status !== 'paused') return;

    item.status = 'queued';
    item.processing = false;
    this.touch(id);
    this.notify();
    this.processQueue();
  }

  // Limpeza de parciais (.part/.ytdl/.cuttmp/-Frag*). Nunca toca o arquivo
  // final — seguro p/ qualquer status.
  private fireCleanup(id: string, filePath?: string) {
    this.trackNative(id, import('@tauri-apps/api/core').then(({ invoke }) =>
      invoke('ytdlp_cleanup', { id, filePath })
    ));
  }

  cancelDownload(id: string, advanceQueue = true) {
    this.stopDownloads(true, id, advanceQueue);
  }

  // Ativo: encerra antes de remover. Finalizado: mantém o arquivo em disco.
  removeDownload(id: string) {
    this.attempts.delete(id);
    const item = this.items.find(i => i.id === id);
    if (!item) return;
    const isActive = ['queued', 'downloading', 'paused'].includes(item.status);
    if (isActive) {
      item.status = 'cancelled';
      const cancelFn = this.cancelFns.get(id);
      if (cancelFn) {
        try { cancelFn(true); } catch {}
        this.cancelFns.delete(id);
      } else {
        this.forceNativeCancel(id, true, item.title);
      }
      this.stopPoll(id);
      this.unlistenFns.get(id)?.();
      this.unlistenFns.delete(id);
      this.lastProgressNotify.delete(id);
      this.lastEventAt.delete(id);
      this.lastEventSig.delete(id);
      this.fireCleanup(item.id, item.filePath);
    } else {
      this.fireCleanup(item.id, item.filePath);
    }
    this.items = this.items.filter(i => i.id !== id);
    this.notify(true);
    this.processQueue();
  }

  // Mata um nativo órfão (sem handle local): reload com download correndo,
  // item pausado sem cancelFn, etc. Fire-and-forget — erro significa "nada
  // rodando", que já é o estado desejado.
  private forceNativeCancel(id: string, cleanup: boolean, title = '') {
    this.trackNative(id, import('@tauri-apps/api/core').then(({ invoke }) =>
      invoke('ytdlp_cancel', { id, cleanup, title })
    ));
  }

  // Registra um arquivo já salvo em disco (ex. capa) como item concluído,
  // para aparecer na aba Downloads com 100%. Sem processo, sem parciais.
  registerCompletedFile(info: {
    title: string;
    filePath: string;
    size: number;
    platform: PlatformId;
    url: string;
    thumbnailUrl?: string;
    ext: string;
  }) {
    const now = new Date().toISOString();
    const ext = (info.ext || 'jpg').toLowerCase();
    const newItem: DownloadItem = {
      id: `file_${Date.now()}_${Math.floor(Math.random() * 10000)}`,
      title: info.title,
      thumbnailUrl: info.thumbnailUrl || '',
      platform: info.platform,
      format: {
        id: `file-${ext}`,
        ext,
        quality: 'original',
        sizeEst: '',
        sizeBytes: info.size,
        codec: '',
        type: 'image',
      },
      sizeTotal: info.size,
      sizeDownloaded: info.size,
      progress: 100,
      speed: 0,
      eta: 0,
      status: 'completed',
      addedAt: now,
      finishedAt: now,
      url: info.url,
      filePath: info.filePath,
    };
    this.items.unshift(newItem);
    this.notify();
  }

  clearCompleted() {
    const removed = this.items.filter(i => ['completed', 'failed', 'cancelled'].includes(i.status));
    this.items = this.items.filter(i => !['completed', 'failed', 'cancelled'].includes(i.status));
    for (const item of removed) {
      this.fireCleanup(item.id, item.filePath);
    }
    this.notify();
  }

  retryDownload(id: string) {
    const item = this.items.find(i => i.id === id);
    if (!item || !['failed', 'cancelled'].includes(item.status)) return;

    // Reaproveita o preset anterior no argv; zera contadores p/ não exibir
    // bytes obsoletos enquanto retoma o .part.
    item.status = 'queued';
    item.progress = 0;
    item.speed = 0;
    item.eta = 0;
    item.sizeDownloaded = 0;
    item.processing = false;
    item.error = undefined;
    item.subWarning = undefined;
    this.touch(id);
    this.notify();
    this.processQueue();
  }

  pauseAll() {
    this.stopDownloads(false);
  }

  resumeAll() {
    let changed = false;
    this.items = this.items.map(item => {
      if (item.status !== 'paused') return item;
      changed = true;
      return { ...item, status: 'queued', processing: false };
    });
    if (!changed) return;
    this.notify();
    this.processQueue();
  }

  cancelAll() {
    this.stopDownloads(true);
  }

  private processQueue() {
    const maxConcurrent = this.settings.maxConcurrent || 3;
    let available = maxConcurrent;
    for (const item of this.items) {
      if (item.status === 'downloading' && --available <= 0) return;
    }
    // A posição persistida já codifica a prioridade, inclusive após mover.
    for (const item of this.getQueuedDownloads().slice(0, available)) {
      this.startDownload(item);
    }
  }

  private async startDownload(item: DownloadItem) {
    // Uma resposta atrasada da tentativa anterior não pode tocar o retry.
    const attempt = Symbol(item.id);
    this.attempts.set(item.id, attempt);
    item.status = 'downloading';
    this.lastEventAt.set(item.id, Date.now());
    this.lastEventSig.delete(item.id);
    this.touch(item.id);
    this.notify();

    // O transporte Tauri é compartilhado entre desktop e Android.
    const isTauri = typeof window !== 'undefined' && ('__TAURI__' in window || '__TAURI_INTERNALS__' in window);
    if (!isTauri) {
      this.attempts.delete(item.id);
      const live = this.items.find(i => i.id === item.id) ?? item;
      live.status = 'failed';
      live.error = 'Download disponível apenas no app desktop';
      this.touch(live.id);
      this.notify();
      return;
    }
    // Arquivo final já em disco (kill após renomear): conclui sem spawn.
    const previous = this.pendingNative.get(item.id);
    if (previous) await previous;
    if (this.attempts.get(item.id) !== attempt) return;
    const healed = await this.completeFromDiskIfPresent(item, attempt);
    if (this.attempts.get(item.id) !== attempt) return;
    if (healed) {
      this.attempts.delete(item.id);
      this.processQueue();
      return;
    }
    try {
      await this.startTauriDownload(item, attempt);
    } finally {
      if (this.attempts.get(item.id) === attempt) this.attempts.delete(item.id);
    }
  }
  private async startTauriDownload(item: DownloadItem, attempt: symbol) {
    const current = () => this.attempts.get(item.id) === attempt;
    const { adapterErrorMessage } = await import('../ytdlp/YtDlpAdapter');
    try {
      const { invoke } = await import('@tauri-apps/api/core');
      const { listen } = await import('@tauri-apps/api/event');

      if (!current()) return;
      const outputDir = this.settings.defaultDir || undefined;

      // Prepare params for ytdlp_download (uses DownloadParams from args.rs)
      const params = {
        id: item.id,
        url: item.url,
        title: item.title,
        format: item.formatString,
        audioOnly: item.audioOnly,
        audioFormat: item.audioFormat,
        audioQuality: item.audioQuality,
        writeSubs: item.writeSubs,
        writeAutoSubs: item.writeAutoSubs,
        subLangs: item.subLangs,
        subFormat: item.subFormat,
        embedSubs: item.embedSubs,
        writeThumbnail: item.writeThumbnail,
        embedThumbnail: item.embedThumbnail,
        embedMetadata: item.embedMetadata,
        mergeOutputFormat: item.mergeOutputFormat,
        restrictFilenames: item.restrictFilenames,
        concurrentFragments: item.concurrentFragments,
        retries: item.retries,
        keepVideo: item.keepVideo,
        videoOnly: item.videoOnly,
        downloadSections: item.downloadSections,
        sponsorblockRemove: item.sponsorblockRemove,
        fpsMax: item.fpsMax,
        customFilename: item.customFilename,
        videoCodec: item.videoCodec,
        normalizeAudio: item.normalizeAudio,
        videoSharpen: item.videoSharpen,
        bandLimit: item.bandLimit,
        noOverwrites: item.noOverwrites,
        // Android: subpasta pública (MediaStore). `??` preserva "" (raiz de
        // Downloads); ausente = padrão. Desktop ignora.
        mobilePublicSubdir: this.settings.mobilePublicSubdir ?? 'LinkFetcher',
        outputDir,
      };

      let started = false;
      let settled = false;
      const finish = () => {
        if (settled) return;
        settled = true;
        this.stopPoll(item.id);
        this.unlistenFns.get(item.id)?.();
        this.unlistenFns.delete(item.id);
      };

      // Handler de progresso unificado (suporta listen do Tauri desktop e CustomEvent no Android)
      const handleProgressData = (data: any) => {
        if (!started || settled || !current() || !data || data.id !== item.id) return;
        const sig = progressEventSignature(data);
        if (this.lastEventSig.get(item.id) === sig) return;
        this.lastEventSig.set(item.id, sig);
        this.lastEventAt.set(item.id, Date.now());

        if (data.type === 'progress') {
          this.applyProgressEvent(item.id, data);
        } else if (data.type === 'processing') {
          this.markProcessing(item.id);
        } else if (data.type === 'activity') {
          const live = this.items.find(i => i.id === item.id);
          if (live && live.status === 'downloading') {
            live.activity = formatActivityMessage(data, this.settings.language);
            this.touch(live.id);
            this.notify(false);
          }
        } else if (data.type === 'destination' && typeof data.path === 'string' && data.path) {
          // Caminho final conhecido cedo: persiste p/ reconciliar após kill.
          const live = this.items.find(i => i.id === item.id);
          if (live && ['downloading', 'queued', 'paused'].includes(live.status)) {
            live.filePath = data.path;
            this.touch(live.id);
            this.notify(true);
          }
        } else if (data.type === 'complete' || data.type === 'error') {
          finish();
          if (this.applyTerminalEvent(item.id, data)) {
            this.processQueue();
          }
        }
      };

      // Transporte duplo no Android (Tauri-listen + CustomEvent): só um
      // deles já falhou em campo — os dois ficam.
      const unlisten = await listen('yt-dlp-progress', (event) => {
        handleProgressData(event.payload);
      });

      if (!current()) { unlisten(); return; }

      // Listen for yt-dlp-progress CustomEvents (Android WebView)
      const onCustomProgress = (e: Event) => {
        handleProgressData((e as CustomEvent).detail);
      };
      if (typeof window !== 'undefined') {
        window.addEventListener('yt-dlp-progress', onCustomProgress);
      }
      this.unlistenFns.set(item.id, () => {
        try { unlisten(); } catch { /* unlisten idempotente */ }
        if (typeof window !== 'undefined') {
          window.removeEventListener('yt-dlp-progress', onCustomProgress);
        }
      });
      // Poll de segurança (só Android, 1x/s): request/response sobrevive
      // onde o push morre.
      if (typeof navigator !== 'undefined' && /Android/i.test(navigator.userAgent)) {
        this.stopPoll(item.id);
        const timer = setInterval(() => {
          if (current()) this.pollProgress(item.id, attempt).catch(() => {});
        }, 1000);
        this.pollTimers.set(item.id, timer);
      }

      // Kill hook p/ cancel/pausa. `cleanup` explícito: pause=false
      // preserva o .part; cancel/delete=true apaga.
      this.cancelFns.set(item.id, (cleanup: boolean) => {
        finish();
        this.lastProgressNotify.delete(item.id);
        this.lastEventAt.delete(item.id);
        this.lastEventSig.delete(item.id);
        this.unlistenFns.get(item.id)?.();
        this.unlistenFns.delete(item.id);
        const args = cleanup
          ? { id: item.id, cleanup: true, title: item.title }
          : { id: item.id, title: item.title };
        this.trackNative(item.id, invoke('ytdlp_cancel', args));
      });

      // Start download
      started = true;
      const download = invoke<string | { filePath: string; size?: number; subWarning?: string }>('ytdlp_download', { options: params });
      this.trackNative(item.id, download);
      const result = await download;
      if (!current()) return;
      finish();
      const file = typeof result === 'string' ? { filePath: result } : result;
      if (!file?.filePath) throw new Error('Download sem arquivo final');
      if (this.applyTerminalEvent(item.id, { ...file, type: 'complete' })) {
        this.processQueue();
      }
    } catch (error: unknown) {
      if (!current()) return;
      const message = adapterErrorMessage(error, 'Download failed');
      if (this.applyTerminalEvent(item.id, { type: 'error', message })) this.processQueue();
    }
  }

  // Reordena por id: o índice visível é da lista filtrada, não do interno.
  moveQueuedItem(id: string, delta: -1 | 1): void {
    const queued = this.getQueuedDownloads();
    const from = queued.findIndex(i => i.id === id);
    if (from < 0) return;
    const to = from + delta;
    if (to < 0 || to >= queued.length) return;

    const [moved] = queued.splice(from, 1);
    queued.splice(to, 0, moved);

    // Não-queued mantêm lugar; só a ordem dos queued muda.
    this.items = this.items.map(i => i.status === 'queued' ? queued.pop()! : i);
    this.notify();
  }

  clearHistory(): void {
    const removed = this.items.filter(i => !['queued', 'downloading', 'paused'].includes(i.status));
    this.items = this.items.filter(i => ['queued', 'downloading', 'paused'].includes(i.status));
    for (const item of removed) {
      this.fireCleanup(item.id, item.filePath);
    }
    this.notify();
  }

  // Terminal (complete/error) no item VIVO (find por id): o closure é
  // anterior ao `touch` — sem o re-find a transição ia para um órfão.
  // Retorna true numa transição real (chamador avança a fila).
  private applyTerminalEvent(id: string, data: any): boolean {
    const index = this.items.findIndex(i => i.id === id);
    if (index < 0 || this.items[index].status !== 'downloading') return false;
    // Preserva o status anterior para o comparador React.memo da lista.
    const live = { ...this.items[index] };
    if (data.type === 'complete') {
      live.status = 'completed';
      live.progress = 100;
      live.speed = 0;
      live.eta = 0;
      live.processing = false;
      live.activity = undefined;
      if (data.filePath) live.filePath = data.filePath;
      if (data.publicUri) live.publicUri = data.publicUri;
      if (data.subWarning) live.subWarning = data.subWarning;
      if (data.size && data.size > 0) {
        live.sizeTotal = data.size;
        live.sizeDownloaded = data.size;
      }
      live.finishedAt = new Date().toISOString();
    } else if (data.type === 'error') {
      live.status = 'failed';
      live.processing = false;
      const rawMsg = data.message || 'Download failed';
      const localized = this.settings.language === 'en' && rawMsg.includes('Selecione a pasta de destino novamente nas configurações')
        ? 'Destination folder is no longer accessible. Please reselect it in Settings.'
        : rawMsg;
      live.error = withRateLimitHint(localized, this.settings.language);
    } else {
      return false;
    }
    this.items[index] = live;
    this.attempts.delete(id);
    this.stopPoll(id);
    this.cancelFns.delete(id);
    this.lastProgressNotify.delete(id);
    this.lastEventAt.delete(id);
    this.lastEventSig.delete(id);
    this.unlistenFns.get(id)?.();
    this.unlistenFns.delete(id);
    this.notify();
    return true;
  }

  // Marca a fase silenciosa do ffmpeg (merge/recode/extract): sem o
  // rótulo a barra congela no último % com velocidade fantasma. Vale
  // para push (`processing`) e poll (`jobProgress.processing`, Android).
  private markProcessing(id: string) {
    const live = this.items.find(i => i.id === id);
    if (!live || live.status !== 'downloading' || live.processing) return;
    live.processing = true;
    live.speed = 0;
    live.eta = 0;
    live.activity = this.settings.language === 'en' ? 'Merging…' : 'Mesclando…';
    this.touch(live.id);
    this.notify();
  }

  // Aplica um evento de progresso (push ou poll): corpo único p/ não
  // divergir. Throttle de notify continua valendo (500ms Android).
  private applyProgressEvent(id: string, data: any) {
    const item = this.items.find(i => i.id === id);
    if (!item || item.status !== 'downloading') return;
    item.progress = typeof data.percent === 'number' ? data.percent : (parseFloat(data.percent) || 0);
    item.speed = smoothSpeed(item.speed, parseIpcNumber(data.speed));
    item.eta = parseIpcNumber(data.eta);
    // Linha zerada num stall (throttle/429) não apaga a prova de vida: o
    // último sinal (`Iniciando…`, `Extraindo…`, `Tentando de novo…`,
    // `Mesclando…`) fica visível até os bytes voltarem a andar.
    if (!item.processing && progressShowsMovement(data.downloaded, item.progress)) {
      item.activity = undefined;
    }
    if (data.downloaded && data.downloaded > 0) {
      item.sizeDownloaded = data.downloaded;
    }
    if (data.total && data.total > 0) {
      item.sizeTotal = data.total;
    }
    const now = Date.now();
    const isAndroid = typeof navigator !== 'undefined' && /Android/i.test(navigator.userAgent);
    if (shouldNotifyProgress(now, this.lastProgressNotify.get(item.id) ?? 0, isAndroid)) {
      this.lastProgressNotify.set(item.id, now);
      this.notifyItem(item.id);
    }
  }

  // Poll de segurança (só Android): se o job sumiu, reconcilia na hora.
  private async pollProgress(id: string, attempt: symbol) {
    const item = this.items.find(i => i.id === id);
    if (!item || item.status !== 'downloading') {
      this.stopPoll(id);
      return;
    }
    let invokeFn: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
    try {
      ({ invoke: invokeFn } = await import('@tauri-apps/api/core'));
    } catch {
      return;
    }
    let snap: any = null;
    try {
      snap = await invokeFn('ytdlp_job_progress', { id });
    } catch {
      return;
    }
    if (this.attempts.get(id) !== attempt) return;
    if (!snap || snap.active !== true) {
      this.stopPoll(id);
      this.reconcileJob(id).catch(() => {});
      return;
    }
    if (typeof snap.percent !== 'number') return;
    // Pós-processamento visto pelo plugin mas com push morto: marca aqui.
    if (snap.processing === true) this.markProcessing(id);
    // Reaproveita o caminho do push: dedupe + throttle + touch valem igual.
    this.applyProgressEvent(id, {
      id, type: 'progress',
      percent: snap.percent, speed: snap.speed, eta: snap.eta,
      downloaded: snap.downloaded, total: snap.total,
    });
  }

  // Reconciliação direta de um job específico consultando o estado Kotlin no Android
  async reconcileJob(id: string) {
    if (typeof navigator === 'undefined' || !/Android/i.test(navigator.userAgent)) return;
    const attempt = this.attempts.get(id);
    if (!attempt || !this.cancelFns.has(id)) return;
    try {
      const { invoke } = await import('@tauri-apps/api/core');
      const st: any = await invoke('ytdlp_job_state', { id });
      if (this.attempts.get(id) !== attempt || st?.state !== 'finished') return;
      const terminal = st.ok && st.filePath
        ? { type: 'complete', filePath: st.filePath, publicUri: st.publicUri, size: st.size, subWarning: st.subWarning }
        : { type: 'error', message: st.error || (this.settings.language === 'en'
          ? 'Download interrupted in background — tap to retry'
          : 'Download interrompido em segundo plano — toque para repetir') };
      this.stopPoll(id);
      if (this.applyTerminalEvent(id, terminal)) this.processQueue();
    } catch {
      // Reconciliação silenciosa
    }
  }

  // Pós-background (Android): evento com WebView suspenso é descartado.
  // Na volta, consulta o desfecho ao Kotlin sem reiniciar (só `finished`).
  async reconcileStuck(force = false) {
    if (typeof navigator === 'undefined' || !/Android/i.test(navigator.userAgent)) return;
    const STALE_MS = force ? 0 : 20_000;
    const now = Date.now();
    const stale = this.items.filter(i =>
      i.status === 'downloading' && (force || (now - (this.lastEventAt.get(i.id) ?? 0)) >= STALE_MS)
    );
    if (stale.length === 0) return;
    for (const item of stale) {
      await this.reconcileJob(item.id);
    }
  }

  // Progress helpers
  getOverallProgress(): { total: number; downloaded: number; percentage: number } {
    const active = this.items.filter(i => ['queued', 'downloading', 'paused'].includes(i.status));
    const total = active.reduce((sum, i) => sum + (i.sizeTotal || 0), 0);
    const downloaded = active.reduce((sum, i) => sum + (i.sizeDownloaded || 0), 0);
    return {
      total,
      downloaded,
      percentage: total > 0 ? Math.round((downloaded / total) * 100) : 0,
    };
  }

  getActiveDownloads(): DownloadItem[] {
    return this.items.filter(i => i.status === 'downloading');
  }

  getQueuedDownloads(): DownloadItem[] {
    return this.items.filter(i => i.status === 'queued').reverse();
  }

  getCompletedDownloads(): DownloadItem[] {
    return this.items.filter(i => i.status === 'completed');
  }

  getFailedDownloads(): DownloadItem[] {
    return this.items.filter(i => i.status === 'failed');
  }

  getCancelledDownloads(): DownloadItem[] {
    return this.items.filter(i => i.status === 'cancelled');
  }

  getPausedDownloads(): DownloadItem[] {
    return this.items.filter(i => i.status === 'paused');
  }
}

// Singleton export
export const DownloadEngine = new DownloadEngineClass();
export default DownloadEngine;
