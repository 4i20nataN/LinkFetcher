import { commitChanges, exportLinksBackup, importLinksBackup, linkKeys, readSavedLinks } from './linksBackup';
import { FavoriteItem, DownloadLaterItem, AppSettings, DEFAULT_SETTINGS, sanitizeSettings } from '../../types';

export class StorageService {
  static getFavorites(): FavoriteItem[] {
    try {
      return readSavedLinks('favorites');
    } catch (_) {
      return [];
    }
  }

  static saveFavorites(favs: FavoriteItem[]) {
    try {
      localStorage.setItem(linkKeys.favorites, JSON.stringify(favs));
      return true;
    } catch (e) {
      // Quota esgotada/modo privado: loga em vez de estourar no handler do clique.
      console.error('[Storage] saveFavorites falhou:', e);
      return false;
    }
  }

  static toggleFavorite(fav: Omit<FavoriteItem, 'dateAdded'>): boolean {
    let list;
    try { list = readSavedLinks('favorites'); } catch { return false; }
    const index = list.findIndex(f => f.url === fav.url);
    let isAdded = false;

    if (index >= 0) {
      list.splice(index, 1);
    } else {
      list.unshift({
        ...fav,
        dateAdded: new Date().toISOString()
      });
      isAdded = true;
    }
    return this.saveFavorites(list) && isAdded;
  }

  static isFavorite(url: string): boolean {
    let list;
    try { list = readSavedLinks('favorites'); } catch { return false; }
    return list.some(f => f.url === url);
  }

  static updateFavoriteNotes(id: string, notes: string) {
    let list;
    try { list = readSavedLinks('favorites'); } catch { return false; }
    const item = list.find(f => f.id === id);
    if (item) {
      item.notes = notes;
      this.saveFavorites(list);
    }
  }

  static getDownloadLater(): DownloadLaterItem[] {
    try {
      return readSavedLinks('downloadLater');
    } catch (_) {
      return [];
    }
  }

  static saveDownloadLater(list: DownloadLaterItem[]) {
    try {
      localStorage.setItem(linkKeys.downloadLater, JSON.stringify(list));
      return true;
    } catch (e) {
      // Quota esgotada/modo privado: loga em vez de estourar no handler do clique.
      console.error('[Storage] saveDownloadLater falhou:', e);
      return false;
    }
  }

  static addToDownloadLater(item: Omit<DownloadLaterItem, 'dateAdded'>): boolean {
    let list;
    try { list = readSavedLinks('downloadLater'); } catch { return false; }
    const exists = list.some(l => l.url === item.url);
    if (exists) return false;

    list.unshift({
      ...item,
      dateAdded: new Date().toISOString()
    });
    return this.saveDownloadLater(list);
  }

  static removeFromDownloadLater(url: string) {
    let list;
    try { list = readSavedLinks('downloadLater'); } catch { return false; }
    const filtered = list.filter(l => l.url !== url);
    this.saveDownloadLater(filtered);
  }

  static isDownloadLater(url: string): boolean {
    return this.getDownloadLater().some(l => l.url === url);
  }

  static getSettings(): AppSettings {
    try {
      const data = localStorage.getItem('universal_downloader_settings');
      // Sanitiza campo a campo: `null`, parcial ou tipo errado nunca quebra
      // nem mente estado — cai no default seguro.
      if (data) return sanitizeSettings(JSON.parse(data));
    } catch (_) {
    }
    return { ...DEFAULT_SETTINGS };
  }

  static saveSettings(settings: AppSettings) {
    try {
      localStorage.setItem('universal_downloader_settings', JSON.stringify(settings));
    } catch (e) {
      // Quota esgotada/modo privado: loga em vez de estourar no handler do clique.
      console.error('[Storage] saveSettings falhou:', e);
    }
  }

  static clearAllData() {
    // Apenas o escopo da confirmação de reset. Licença, checkout e
    // "Baixar depois" pertencem a fluxos independentes.
    const keys = [
      'universal_downloader_settings', linkKeys.favorites, linkKeys.downloads,
      linkKeys.downloads + '.bak', linkKeys.downloads + '.corrupt',
      'universal_downloader_analyzer_state',
    ];
    commitChanges(keys.map(key => ({ key, before: localStorage.getItem(key), after: null })));
  }

  static exportLinksBackup = exportLinksBackup;
  static importLinksBackup = importLinksBackup;
}
