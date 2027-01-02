import type { DownloadItem } from '../../types';

// Guarda valores, pois o engine pode atualizar objetos de uma emissão anterior.
// A primeira emissão é o histórico restaurado. Um retry pode notificar de novo.
export function createNotificationTracker() {
  let previous: Map<string, DownloadItem['status']> | undefined;
  return (items: DownloadItem[]) => {
    const next = new Map<string, DownloadItem['status']>();
    const events: DownloadItem[] = [];
    for (const item of items) {
      next.set(item.id, item.status);
      if (previous && (item.status === 'completed' || item.status === 'failed')
        && previous.get(item.id) !== item.status) events.push(item);
    }
    previous = next;
    return events;
  };
}
