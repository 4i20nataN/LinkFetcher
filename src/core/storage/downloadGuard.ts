import { DownloadEngine } from '../engine/DownloadEngine';

// Consulta o engine no clique, sem depender do último render do React.
export function hasPendingDownloads() {
  return DownloadEngine.getItems().some(item =>
    item.status === 'downloading' || item.status === 'queued' || item.status === 'paused');
}
