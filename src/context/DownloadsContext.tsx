/**
 * DownloadsContext - Active downloads state.
 * Consumed by 2 components (DownloadManager, Sidebar).
 */

import React, { createContext, useContext, useState, useEffect, useMemo, useRef } from 'react';
import type { DownloadItem } from '../types';
import { DownloadEngine } from '../core/engine/DownloadEngine';
import { createNotificationTracker } from '../core/engine/notificationTransitions';
import { useSettings } from './SettingsContext';
import { isAndroid } from '../core/platform';

interface DownloadsContextType {
  downloads: DownloadItem[];
}

const DownloadsContext = createContext<DownloadsContextType | undefined>(undefined);

export const DownloadsProvider: React.FC<{ children: React.ReactNode }> = ({ children }) => {
  const [downloads, setDownloads] = useState<DownloadItem[]>([]);
  const { settings } = useSettings();
  // Settings via ref: o handler roda a cada tick — ler da store ali custa;
  // o ref acompanha sem re-assinar o listener.
  const settingsRef = useRef(settings);
  settingsRef.current = settings;

  useEffect(() => {
    const trackNotifications = createNotificationTracker();
    const handleUpdate = (items: DownloadItem[]) => {
      setDownloads(items);
      const events = trackNotifications(items);
      const s = settingsRef.current;
      // Android já notifica pelo Kotlin. Não reproduzir avisos ao reativar.
      if (!events.length || s.notifications === false || isAndroid()) return;
      const en = s.language === 'en';
      for (const item of events) {
        if (item.status === 'completed') {
          import('../native/notify').then(({ sendDownloadNotification }) =>
            sendDownloadNotification(
              en ? 'Download complete' : 'Download concluído',
              item.title,
            ).catch(() => {})
          ).catch(() => {});
        } else if (item.status === 'failed') {
          import('../native/notify').then(({ sendDownloadNotification }) =>
            sendDownloadNotification(
              en ? 'Download failed' : 'Falha no download',
              item.title,
            ).catch(() => {})
          ).catch(() => {});
        }
      }
    };
    DownloadEngine.addListener(handleUpdate);
    // Retorno ao foreground / foco: reconcilia jobs concluídos durante standby/segundo plano
    const onVisible = () => {
      if (document.visibilityState === 'visible') {
        DownloadEngine.reconcileStuck(true).catch(() => {});
      }
    };
    document.addEventListener('visibilitychange', onVisible);
    window.addEventListener('focus', onVisible);
    return () => {
      DownloadEngine.removeListener(handleUpdate);
      document.removeEventListener('visibilitychange', onVisible);
      window.removeEventListener('focus', onVisible);
    };
  }, []);

  const value = useMemo(() => ({
    downloads,
  }), [downloads]);

  return (
    <DownloadsContext.Provider value={value}>
      {children}
    </DownloadsContext.Provider>
  );
};

export const useDownloads = () => {
  const context = useContext(DownloadsContext);
  if (!context) {
    throw new Error('useDownloads must be used within a DownloadsProvider');
  }
  return context;
};

/**
 * Contador barato p/ badges: só propaga quando a CONTAGEM muda (não a cada
 * tick de progresso).
 */
export const useDownloadCount = (statuses: string[]): number => {
  const key = statuses.join(',');
  const [count, setCount] = useState(() =>
    DownloadEngine.getItems().filter(i => statuses.includes(i.status)).length
  );

  useEffect(() => {
    const wanted = key.split(',');
    const update = (items: DownloadItem[]) => {
      const c = items.filter(i => wanted.includes(i.status)).length;
      setCount(prev => (prev === c ? prev : c));
    };
    DownloadEngine.addListener(update);
    return () => {
      DownloadEngine.removeListener(update);
    };
  }, [key]);

  return count;
};
