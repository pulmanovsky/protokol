'use client';

import { useState, useEffect } from 'react';
import { invoke } from '@/lib/settingsInvoke';
import { listen } from '@tauri-apps/api/event';
import { toast } from '@/lib/notice';
import { ModelRow, sizeText, type ModelRowState } from '@/components/settings/ModelRow';

interface ModelInfo {
  name: string;
  display_name: string;
  status: {
    type: 'not_downloaded' | 'downloading' | 'available' | 'corrupted' | 'error';
    progress?: number;
  };
  size_mb: number;
  context_size: number;
  description: string;
  gguf_file: string;
}

interface DownloadProgressInfo {
  downloadedMb: number;
  totalMb: number;
  speedMbps: number;
}

interface BuiltInModelManagerProps {
  selectedModel: string;
  onModelSelect: (model: string) => void;
  /** The person pressed «Вибрати» (not a choice made for them while the list loads) */
  onModelChosen?: (model: string) => void;
  layout?: 'inline' | 'dialog';
}

export function BuiltInModelManager({
  selectedModel,
  onModelSelect,
  onModelChosen,
  layout = 'inline',
}: BuiltInModelManagerProps) {
  const [models, setModels] = useState<ModelInfo[]>([]);
  const [isLoading, setIsLoading] = useState<boolean>(false);
  const [hasFetched, setHasFetched] = useState<boolean>(false);
  const [downloadProgress, setDownloadProgress] = useState<Record<string, number>>({});
  const [downloadProgressInfo, setDownloadProgressInfo] = useState<Record<string, DownloadProgressInfo>>({});
  const [downloadingModels, setDownloadingModels] = useState<Set<string>>(new Set());
  // The one model advised for this Mac (by its memory); null until the answer is in
  const [recommended, setRecommended] = useState<string | null>(null);
  useEffect(() => {
    invoke<string>('builtin_ai_get_recommended_model')
      .then(setRecommended)
      .catch(() => setRecommended(''));
  }, []);

  const fetchModels = async () => {
    try {
      setIsLoading(true);
      const data = (await invoke('builtin_ai_list_models')) as ModelInfo[];
      setModels(data);

      // Auto-select first available model if none selected
      if (data.length > 0 && !selectedModel) {
        const firstAvailable = data.find((m) => m.status.type === 'available');
        if (firstAvailable) {
          onModelSelect(firstAvailable.name);
        }
      }
    } catch (error) {
      console.error('Failed to fetch built-in AI models:', error);
      toast.error('Не вдалося завантажити моделі');
    } finally {
      setIsLoading(false);
      setHasFetched(true);
    }
  };

  useEffect(() => {
    fetchModels();
  }, []);

  // Listen for download progress events
  useEffect(() => {
    let unlisten: (() => void) | undefined;

    const setupListener = async () => {
      unlisten = await listen('builtin-ai-download-progress', (event: any) => {
        const { model, progress, downloaded_mb, total_mb, speed_mbps, status } = event.payload;

        // Update percentage progress
        setDownloadProgress((prev) => ({
          ...prev,
          [model]: progress,
        }));

        // Update detailed progress info (MB, speed)
        setDownloadProgressInfo((prev) => ({
          ...prev,
          [model]: {
            downloadedMb: downloaded_mb ?? 0,
            totalMb: total_mb ?? 0,
            speedMbps: speed_mbps ?? 0,
          },
        }));

        // Handle downloading status - restore downloadingModels state on modal reopen
        if (status === 'downloading') {
          setDownloadingModels((prev) => {
            if (!prev.has(model)) {
              const newSet = new Set(prev);
              newSet.add(model);
              return newSet;
            }
            return prev;
          });
        }

        // Handle completed status
        if (status === 'completed') {
          setDownloadingModels((prev) => {
            const newSet = new Set(prev);
            newSet.delete(model);
            return newSet;
          });
          // Clean up progress state
          setDownloadProgress((prev) => {
            const { [model]: _, ...rest } = prev;
            return rest;
          });
          setDownloadProgressInfo((prev) => {
            const { [model]: _, ...rest } = prev;
            return rest;
          });
          // Refresh models list
          fetchModels();
          toast.success(`Модель ${model} завантажено`);
        }

        // Handle cancelled status
        if (status === 'cancelled') {
          setDownloadingModels((prev) => {
            const newSet = new Set(prev);
            newSet.delete(model);
            return newSet;
          });
          // Clean up progress state
          setDownloadProgress((prev) => {
            const { [model]: _, ...rest } = prev;
            return rest;
          });
          setDownloadProgressInfo((prev) => {
            const { [model]: _, ...rest } = prev;
            return rest;
          });
          // Refresh models list
          fetchModels();
        }

        // Handle error status
        if (status === 'error') {
          setDownloadingModels((prev) => {
            const newSet = new Set(prev);
            newSet.delete(model);
            return newSet;
          });
          // Clean up progress state
          setDownloadProgress((prev) => {
            const { [model]: _, ...rest } = prev;
            return rest;
          });
          setDownloadProgressInfo((prev) => {
            const { [model]: _, ...rest } = prev;
            return rest;
          });

          // Update model status to error locally instead of fetching from backend
          // Backend doesn't persist error status, so fetchModels() would return not_downloaded
          setModels((prevModels) =>
            prevModels.map((m) =>
              m.name === model
                ? {
                    ...m,
                    status: {
                      type: 'error',
                      progress: 0,
                    } as any,
                  }
                : m
            )
          );

          // Don't show error toast here - DownloadProgressToast already handles it
          // Don't call fetchModels() - it would overwrite error status with not_downloaded
        }
      });
    };

    setupListener();

    return () => {
      if (unlisten) {
        unlisten();
      }
    };
  }, []);

  const downloadModel = async (modelName: string) => {
    try {
      // Optimistically add to downloadingModels for immediate UI feedback
      setDownloadingModels((prev) => new Set([...prev, modelName]));

      await invoke('builtin_ai_download_model', { modelName });
    } catch (error) {
      console.error('Failed to download model:', error);

      // Check if this is a cancellation error (starts with "CANCELLED:")
      const errorMsg = String(error);
      if (errorMsg.startsWith('CANCELLED:')) {
        // Cancel handler already removed from downloadingModels
        // Don't show error toast for cancellations - cancel function already shows info toast
        return;
      }

      // For real errors, show toast and remove from downloading
      toast.error(`Не вдалося завантажити ${modelName}`);

      setDownloadingModels((prev) => {
        const newSet = new Set(prev);
        newSet.delete(modelName);
        return newSet;
      });

      // Refresh model list to get updated Error status from backend
      fetchModels();
    }
  };

  const cancelDownload = async (modelName: string) => {
    try {
      await invoke('builtin_ai_cancel_download', { modelName });
      toast.info(`Завантаження ${modelName} скасовано`);
      setDownloadingModels((prev) => {
        const newSet = new Set(prev);
        newSet.delete(modelName);
        return newSet;
      });
    } catch (error) {
      console.error('Failed to cancel download:', error);
    }
  };

  const deleteModel = async (modelName: string) => {
    try {
      await invoke('builtin_ai_delete_model', { modelName });
      toast.success(`Модель ${modelName} видалено`);
      fetchModels();
    } catch (error) {
      console.error('Failed to delete model:', error);
      toast.error(`Не вдалося видалити ${modelName}`);
    }
  };

  // While the list is read nothing is drawn: the settings section appears whole
  if (!hasFetched || recommended === null || (isLoading && downloadingModels.size === 0)) return null;

  if (models.length === 0) {
    return (
      <div className="settings-block">
        <p className="settings-sub">Вбудованих моделей не знайдено.</p>
      </div>
    );
  }

  // The advised model first, the rest as the app offers them: the same order on every start
  const ordered = [...models].sort((a, b) => Number(b.name === recommended) - Number(a.name === recommended));
  const rows = ordered.map((model) => {
        const downloading = downloadingModels.has(model.name);
        const info = downloadProgressInfo[model.name];
        const available = model.status.type === 'available';
        const damaged = model.status.type === 'corrupted';
        const failed = model.status.type === 'error';
        const chosen = selectedModel === model.name;
        const state: ModelRowState = downloading ? 'downloading' : damaged ? 'damaged' : failed ? 'failed' : !available ? 'missing' : chosen ? 'used' : 'ready';
        return (
          <ModelRow
            key={model.name}
            name={model.display_name || model.name}
            note={`${model.description ? `${model.description.replace(/\.$/, '')} · ` : ''}${sizeText(model.size_mb)}`}
            recommended={model.name === recommended}
            state={state}
            progress={downloadProgress[model.name]}
            progressText={info && info.totalMb > 0 ? `${sizeText(info.downloadedMb)} з ${sizeText(info.totalMb)}` : undefined}
            problem={
              damaged
                ? 'Файл моделі пошкоджено'
                : failed
                  ? 'Модель не завантажилася'
                  : chosen && state === 'missing'
                    ? 'Вибрану модель не завантажено: документ не створиться'
                    : undefined
            }
            onUse={() => (onModelChosen ? onModelChosen(model.name) : onModelSelect(model.name))}
            onDownload={() => downloadModel(model.name)}
            onCancel={() => cancelDownload(model.name)}
            onDelete={chosen && available ? undefined : () => deleteModel(model.name)}
          />
        );
  });

  // In Settings the rows join the group's own list (a hairline between each);
  // in the meeting's window a long list scrolls inside the sheet
  return layout === 'dialog' ? <div className="max-h-[50vh] overflow-y-auto border-t border-[color:var(--hairline)]">{rows}</div> : <>{rows}</>;
}
