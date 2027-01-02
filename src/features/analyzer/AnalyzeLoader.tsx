// Loader de análise de link: leve e discreto no desktop; no Android (ou análises
// longas) exibe etapas progressivas e barra fluida para reduzir a sensação de espera.
import { useEffect, useState } from 'react';
import { Loader2, Sparkles } from 'lucide-react';
import type { AppSettings } from '../../types';
import { isAndroid } from '../../core/platform';
import { getAccentBgClass, getAccentTextClass } from '../../components/ThemeWrapper';

interface AnalyzeLoaderProps {
  settings: AppSettings;
}

export function AnalyzeLoader({ settings }: AnalyzeLoaderProps) {
  const android = isAndroid();
  const isEn = settings.language === 'en';
  const [elapsed, setElapsed] = useState(0);

  useEffect(() => {
    const start = Date.now();
    const timer = setInterval(() => {
      setElapsed(Math.floor((Date.now() - start) / 1000));
    }, 500);
    return () => clearInterval(timer);
  }, []);

  const showDetailed = android || elapsed >= 2;
  const stageText = elapsed < 3
    ? (isEn ? 'Connecting to link…' : 'Conectando ao link…')
    : elapsed < 7
    ? (isEn ? 'Extracting video & audio streams…' : 'Extraindo faixas de vídeo e áudio…')
    : elapsed < 12
    ? (isEn ? 'Analyzing qualities & subtitles…' : 'Analisando qualidades e legendas…')
    : (isEn ? 'Finishing metadata…' : 'Finalizando metadados…');

  const accentBg = getAccentBgClass(settings).split(' ')[0];
  const accentText = getAccentTextClass(settings);

  return (
    <div className="p-4 md:p-6 rounded-2xl lf-surface-40 border lf-border space-y-5 overflow-hidden">
      {showDetailed && (
        <div className="space-y-3">
          <div className="flex items-center justify-between gap-3">
            <div className="flex items-center gap-2.5 min-w-0">
              <div className={`w-8 h-8 rounded-xl lf-surface-raised border lf-border flex items-center justify-center shrink-0 ${accentText}`}>
                <Loader2 size={16} className="animate-spin" />
              </div>
              <div className="min-w-0">
                <p className="text-xs md:text-sm font-semibold text-white truncate flex items-center gap-1.5">
                  <span>{stageText}</span>
                  <Sparkles size={12} className={`${accentText} opacity-80 shrink-0`} />
                </p>
                <p className="text-[10px] lf-text-muted">
                  {android
                    ? (isEn ? 'Embedded engine extracting media info' : 'Motor embarcado extraindo metadados')
                    : (isEn ? 'Fetching available formats' : 'Buscando formatos disponíveis')}
                </p>
              </div>
            </div>
            <span className="text-[11px] font-mono lf-text-muted tabular-nums shrink-0">
              {elapsed}s
            </span>
          </div>
          <div className="relative w-full h-1.5 rounded-full bg-white/5 overflow-hidden">
            <div className={`h-full w-1/3 rounded-full lf-indeterminate-bar ${accentBg}`} />
          </div>
        </div>
      )}

      <div className="animate-pulse space-y-5">
        <div className="flex flex-col md:flex-row gap-6">
          <div className="w-full md:w-56 h-36 lf-surface-raised rounded-xl shrink-0" />
          <div className="flex-1 space-y-4">
            <div className="h-4 lf-surface-raised rounded-full w-2/3" />
            <div className="h-3 lf-surface-raised rounded-full w-1/3" />
            <div className="grid grid-cols-2 gap-4 pt-2">
              <div className="h-3 lf-surface-raised rounded-full w-3/4" />
              <div className="h-3 lf-surface-raised rounded-full w-1/2" />
              <div className="h-3 lf-surface-raised rounded-full w-2/3" />
              <div className="h-3 lf-surface-raised rounded-full w-1/3" />
            </div>
          </div>
        </div>
        <div className="border-t lf-border pt-5 space-y-4">
          <div className="h-4 lf-surface-raised rounded-full w-1/4" />
          <div className="grid grid-cols-2 sm:grid-cols-3 gap-3">
            {[1, 2, 3].map(i => (
              <div key={i} className="h-14 lf-surface-raised rounded-xl" />
            ))}
          </div>
        </div>
      </div>
    </div>
  );
}
