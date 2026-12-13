import { useState, useEffect, useRef } from 'react';
import { useSidebar } from './Sidebar/SidebarProvider';
import { invoke } from '@/lib/settingsInvoke';
import { useOllamaDownload } from '@/contexts/OllamaDownloadContext';
import { BuiltInModelManager } from '@/components/BuiltInModelManager';
import { useConfig } from '@/contexts/ConfigContext';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { isLocalEndpoint } from '@/lib/localEndpoint';
import { isOllamaNotInstalledError } from '@/lib/utils';
import { toast } from '@/lib/notice';
import { SettingsRow } from '@/components/settings/SettingsGroup';
import { ModelRow, sizeText } from '@/components/settings/ModelRow';

/** Ollama's «5.2 GB» the way the other model rows write sizes: «5,2 ГБ» */
function ollamaSizeText(size: string): string {
  const m = /([\d.,]+)\s*(GB|MB|KB)/i.exec(size);
  if (!m) return size;
  const n = parseFloat(m[1].replace(',', '.'));
  const mb = m[2].toUpperCase() === 'GB' ? n * 1000 : m[2].toUpperCase() === 'MB' ? n : n / 1000;
  return sizeText(mb);
}

export interface ModelConfig {
  provider: 'ollama' | 'builtin-ai';
  model: string;
  whisperModel: string;
  apiKey?: string | null;
  ollamaEndpoint?: string | null;
}

interface OllamaModel {
  name: string;
  id: string;
  size: string;
  modified: string;
}

interface ModelSettingsModalProps {
  modelConfig: ModelConfig;
  setModelConfig: (config: ModelConfig | ((prev: ModelConfig) => ModelConfig)) => void;
  onSave: (config: ModelConfig) => void;
  skipInitialFetch?: boolean; // Optional: skip fetching config from backend if parent manages it
  layout?: 'inline' | 'dialog';
}

export function ModelSettingsModal({
  modelConfig: propsModelConfig,
  setModelConfig: propsSetModelConfig,
  onSave,
  skipInitialFetch = false,
  layout = 'inline',
}: ModelSettingsModalProps) {
  // Use ConfigContext if available, fallback to props for backward compatibility
  const configContext = useConfig();
  const modelConfig = configContext?.modelConfig || propsModelConfig;
  const setModelConfig = configContext?.setModelConfig || propsSetModelConfig;

  const [models, setModels] = useState<OllamaModel[]>([]);
  const [error, setError] = useState<string>('');
  const { serverAddress } = useSidebar();
  const [ollamaEndpoint, setOllamaEndpoint] = useState<string>(modelConfig.ollamaEndpoint || '');
  const [isLoadingOllama, setIsLoadingOllama] = useState<boolean>(false);
  const [lastFetchedEndpoint, setLastFetchedEndpoint] = useState<string>(modelConfig.ollamaEndpoint || '');
  const [endpointValidationState, setEndpointValidationState] = useState<'valid' | 'invalid' | 'none'>('none');
  const [hasAutoFetched, setHasAutoFetched] = useState<boolean>(false);
  const hasSyncedFromParent = useRef<boolean>(false);
  const hasLoadedInitialConfig = useRef<boolean>(false);
  const [ollamaNotInstalled, setOllamaNotInstalled] = useState<boolean>(false); // Track if Ollama is not installed

  // Use global download context instead of local state
  const { isDownloading, getProgress, downloadingModels } = useOllamaDownload();

  // Built-in AI models state
  const [builtinAiModels, setBuiltinAiModels] = useState<any[]>([]);

  // What is saved now, to show «Зберегти» in Settings only while the choice
  // on the screen differs from it (the parent reads the saved choice before
  // this block is shown, and tells of a choice saved elsewhere)
  const choiceKey = (c: ModelConfig) => `${c.provider}|${c.model}|${c.ollamaEndpoint ?? ''}`;
  const savedChoice = useRef(choiceKey(modelConfig));
  const unsaved =
    choiceKey({
      ...modelConfig,
      ollamaEndpoint: modelConfig.provider === 'ollama' ? ollamaEndpoint.trim() || null : modelConfig.ollamaEndpoint ?? null,
    }) !== savedChoice.current;

  // Cache models by endpoint to avoid refetching when reverting endpoint changes
  const modelsCache = useRef<Map<string, OllamaModel[]>>(new Map());

  // URL validation helper
  const validateOllamaEndpoint = (url: string): boolean => {
    if (!url.trim()) return true; // Empty is valid (uses default)
    try {
      const parsed = new URL(url);
      return parsed.protocol === 'http:' || parsed.protocol === 'https:';
    } catch {
      return false;
    }
  };

  // Debounced URL validation with visual feedback
  useEffect(() => {
    const timer = setTimeout(() => {
      const trimmed = ollamaEndpoint.trim();

      if (!trimmed) {
        setEndpointValidationState('none');
      } else if (validateOllamaEndpoint(trimmed)) {
        setEndpointValidationState('valid');
      } else {
        setEndpointValidationState('invalid');
      }
    }, 500); // 500ms debounce

    return () => clearTimeout(timer);
  }, [ollamaEndpoint]);

  const modelOptions: Record<string, string[]> = {
    ollama: models.map((model) => model.name),
    'builtin-ai': builtinAiModels.map((m) => m.name),
  };

  // Check if Ollama endpoint has changed but models haven't been fetched yet
  const ollamaEndpointChanged = modelConfig.provider === 'ollama' &&
    ollamaEndpoint.trim() !== lastFetchedEndpoint.trim();

  const isDoneDisabled = modelConfig.provider === 'ollama' && ollamaEndpointChanged;

  useEffect(() => {
    const fetchModelConfig = async () => {
      // If parent component manages config, skip fetch and just mark as loaded
      if (skipInitialFetch) {
        hasLoadedInitialConfig.current = true;
        return;
      }

      try {
        const data = (await invoke('api_get_model_config')) as any;
        if (data && data.provider !== null) {
          setModelConfig(data);

          // Sync ollamaEndpoint state with fetched config
          if (data.ollamaEndpoint) {
            setOllamaEndpoint(data.ollamaEndpoint);
            // Don't set lastFetchedEndpoint here - it will be set after successful model fetch
          }
          hasLoadedInitialConfig.current = true; // Mark that initial config is loaded
        }
      } catch (error) {
        console.error('Failed to fetch model config:', error);
        hasLoadedInitialConfig.current = true; // Mark as loaded even on error
      }
    };

    fetchModelConfig();
  }, [skipInitialFetch]);

  // Sync ollamaEndpoint state when modelConfig.ollamaEndpoint changes from parent
  useEffect(() => {
    const endpoint = modelConfig.ollamaEndpoint || '';
    if (endpoint !== ollamaEndpoint) {
      setOllamaEndpoint(endpoint);
      // Don't set lastFetchedEndpoint here - only after successful model fetch
    }
    // Only mark as synced if we have a valid provider (prevents race conditions during init)
    if (modelConfig.provider) {
      hasSyncedFromParent.current = true; // Mark that we've received prop value
    }
  }, [modelConfig.ollamaEndpoint, modelConfig.provider]);

  // Reset hasAutoFetched flag and clear models when switching away from Ollama
  useEffect(() => {
    if (modelConfig.provider !== 'ollama') {
      setHasAutoFetched(false); // Reset flag so it can auto-fetch again if user switches back
      setModels([]); // Clear models list
      setError(''); // Clear any error state
      setOllamaNotInstalled(false); // Reset installation status
    }
  }, [modelConfig.provider]);

  // Handle endpoint changes - restore cached models or clear
  useEffect(() => {
    if (modelConfig.provider === 'ollama' &&
      ollamaEndpoint.trim() !== lastFetchedEndpoint.trim()) {

      // Check if we have cached models for this endpoint (including empty endpoint = default)
      const cachedModels = modelsCache.current.get(ollamaEndpoint.trim());

      if (cachedModels && cachedModels.length > 0) {
        // Restore cached models and update tracking
        setModels(cachedModels);
        setLastFetchedEndpoint(ollamaEndpoint.trim());
        setError('');
      } else {
        // No cache - clear models and allow refetch
        setHasAutoFetched(false);
        setModels([]);
        setError('');
      }
    }
  }, [ollamaEndpoint, lastFetchedEndpoint, modelConfig.provider]);

  // Manual fetch function for Ollama models
  const fetchOllamaModels = async (silent = false) => {
    const trimmedEndpoint = ollamaEndpoint.trim();

    // Validate URL if provided
    if (trimmedEndpoint && !validateOllamaEndpoint(trimmedEndpoint)) {
      const errorMsg = 'Invalid Ollama endpoint URL. Must start with http:// or https://';
      setError(errorMsg);
      if (!silent) {
        toast.error(errorMsg);
      }
      return;
    }

    setIsLoadingOllama(true);
    setError(''); // Clear previous errors

    try {
      const endpoint = trimmedEndpoint || null;
      const modelList = (await invoke('get_ollama_models', { endpoint })) as OllamaModel[];
      setModels(modelList);
      setLastFetchedEndpoint(trimmedEndpoint); // Track successful fetch

      // Cache the fetched models for this endpoint
      modelsCache.current.set(trimmedEndpoint, modelList);

      // Successfully fetched models, Ollama is installed
      setOllamaNotInstalled(false);
    } catch (err) {
      const errorMsg = err instanceof Error ? err.message : 'Не вдалося завантажити моделі Ollama';
      setError(errorMsg);

      // Check if error indicates Ollama is not installed
      if (isOllamaNotInstalledError(errorMsg)) {
        setOllamaNotInstalled(true);
      } else {
        setOllamaNotInstalled(false);
      }

      if (!silent) {
        toast.error(errorMsg);
      }
      console.error('Error loading models:', err);
    } finally {
      setIsLoadingOllama(false);
    }
  };

  // Auto-fetch models on initial load only (not on endpoint changes)
  useEffect(() => {
    let mounted = true;

    const initialLoad = async () => {
      // Only auto-fetch on initial load if:
      // 1. Provider is ollama
      // 2. Haven't fetched yet
      // 3. Component is still mounted
      // If skipInitialFetch is true, fetch silently (no error toasts)
      if (modelConfig.provider === 'ollama' &&
        !hasAutoFetched &&
        mounted) {
        await fetchOllamaModels(skipInitialFetch); // Silent if skipInitialFetch=true
        setHasAutoFetched(true);
      }
    };

    initialLoad();

    return () => {
      mounted = false;
    };
  }, [modelConfig.provider]); // Only depend on provider, NOT endpoint

  const loadBuiltinAiModels = async () => {
    if (builtinAiModels.length > 0) return; // Already loaded

    try {
      const data = (await invoke('builtin_ai_list_models')) as any[];
      setBuiltinAiModels(data);

      // Auto-select first available model if none selected
      if (data.length > 0 && !modelConfig.model) {
        const firstAvailable = data.find((m: any) => m.status?.type === 'available');
        if (firstAvailable) {
          setModelConfig((prev: ModelConfig) => ({ ...prev, model: firstAvailable.name }));
        }
      }
    } catch (err) {
      console.error('Error loading Built-in AI models:', err);
      toast.error('Не вдалося завантажити вбудовані моделі');
    }
  };

  // Restore cached model when async model lists become available
  useEffect(() => {
    const providerModels = modelOptions[modelConfig.provider];
    if (!providerModels || providerModels.length === 0) return;

    // If current model is already valid, nothing to do
    if (modelConfig.model && providerModels.includes(modelConfig.model)) return;

    // Try to restore from localStorage cache
    const map = JSON.parse(localStorage.getItem('providerModelMap') || '{}');
    const cachedModel = map[modelConfig.provider];
    if (cachedModel && providerModels.includes(cachedModel)) {
      setModelConfig((prev: ModelConfig) => ({ ...prev, model: cachedModel }));
    }
  }, [models, builtinAiModels, modelConfig.provider]);

  const handleProviderChange = (value: string) => {
                const provider = value as ModelConfig['provider'];

                // Clear error state when switching providers
                setError('');

                // Save current provider's model to localStorage before switching
                const map = JSON.parse(localStorage.getItem('providerModelMap') || '{}');
                if (modelConfig.model) {
                  map[modelConfig.provider] = modelConfig.model;
                  localStorage.setItem('providerModelMap', JSON.stringify(map));
                }

                // Try to restore cached model for the new provider
                const savedModel = map[provider];
                const providerModels = modelOptions[provider];
                const defaultModel = providerModels && providerModels.length > 0
                  ? providerModels[0]
                  : '';
                const model = (savedModel && providerModels?.includes(savedModel))
                  ? savedModel
                  : defaultModel;

                setModelConfig({
                  ...modelConfig,
                  provider,
                  model,
                });
                // Load Built-in AI models when selected
                if (provider === 'builtin-ai') {
                  loadBuiltinAiModels();
                }
  };

  const handleSave = async (next?: ModelConfig) => {
    const base = next ?? modelConfig;
    if (base.provider === 'ollama' && !isLocalEndpoint(ollamaEndpoint)) {
      toast.error('Ollama можна використовувати лише на цьому комп’ютері (localhost)');
      return;
    }
    const updatedConfig = {
      ...base,
      apiKey: null,
      ollamaEndpoint: base.provider === 'ollama'
        ? (ollamaEndpoint.trim() || null)
        : (base.ollamaEndpoint || null),
    };
    savedChoice.current = choiceKey(updatedConfig);
    setModelConfig(updatedConfig);
    console.log('ModelSettingsModal - handleSave - Updated ModelConfig:', updatedConfig);

    // Persist confirmed model choice to per-provider cache
    if (updatedConfig.model) {
      const map = JSON.parse(localStorage.getItem('providerModelMap') || '{}');
      map[updatedConfig.provider] = updatedConfig.model;
      localStorage.setItem('providerModelMap', JSON.stringify(map));
    }

    onSave(updatedConfig);
  };

  // Function to download recommended model
  const downloadRecommendedModel = async () => {
    const recommendedModel = 'gemma3:12b';

    // Prevent duplicate downloads (defense in depth - backend also checks)
    if (isDownloading(recommendedModel)) {
      toast.info(`${recommendedModel} уже завантажується`, {
        description: `Завантажено: ${Math.round(getProgress(recommendedModel) || 0)}%`
      });
      return;
    }

    try {
      const endpoint = ollamaEndpoint.trim() || null;

      // The download will be tracked by the global context via events
      // Progress toasts are shown automatically by OllamaDownloadContext
      await invoke('pull_ollama_model', {
        modelName: recommendedModel,
        endpoint
      });

      // Refresh the models list after successful download
      await fetchOllamaModels(true);

      // Note: Model is NOT auto-selected - user must explicitly choose it
      // This respects the database as the single source of truth
    } catch (err) {
      const errorMsg = err instanceof Error ? err.message : 'Не вдалося завантажити модель';
      console.error('Error downloading model:', err);

      // Check if Ollama is not installed and show appropriate error
      if (isOllamaNotInstalledError(errorMsg)) {
        toast.error('Ollama не встановлено', {
          description: 'Встановіть Ollama, щоб завантажувати моделі.',
          duration: 7000,
          action: {
            label: 'Завантажити',
            onClick: () => invoke('open_external_url', { url: 'https://ollama.com/download' })
          }
        });
        // Update the installation status flag
        setOllamaNotInstalled(true);
      }
      // Other errors are handled by the context
    }
  };

  // Function to delete Ollama model
  const deleteOllamaModel = async (modelName: string) => {
    try {
      const endpoint = ollamaEndpoint.trim() || null;
      await invoke('delete_ollama_model', {
        modelName,
        endpoint
      });

      toast.success(`Модель ${modelName} видалено`);
      await fetchOllamaModels(true); // Refresh list
    } catch (err) {
      const errorMsg = err instanceof Error ? err.message : 'Не вдалося видалити модель';
      toast.error(errorMsg);
      console.error('Error deleting model:', err);
    }
  };

  // Track previous downloading models to detect completions
  const previousDownloadingRef = useRef<Set<string>>(new Set());

  // Refresh models list when download completes
  useEffect(() => {
    const current = downloadingModels;
    const previous = previousDownloadingRef.current;

    // Check if any downloads completed (were in previous, not in current)
    for (const modelName of previous) {
      if (!current.has(modelName)) {
        // Download completed, refresh models list
        console.log(`[ModelSettingsModal] Download completed for ${modelName}, refreshing list`);
        fetchOllamaModels(true);
        break; // Only refresh once even if multiple completed
      }
    }

    // Update ref for next comparison
    previousDownloadingRef.current = new Set(current);
  }, [downloadingModels]);

  return (
    // In Settings these are rows of the «Модель для документа» group; in the
    // meeting's window the same rows stand as a list of their own
    <div className={layout === 'dialog' ? 'settings-pane flex flex-col gap-3' : undefined}>
      {layout === 'dialog' && <h3 className="settings-title pr-8">Модель для документа</h3>}
      <div className={layout === 'dialog' ? 'settings-list' : undefined}>
        <SettingsRow label="Джерело моделі">
            <Select
              value={modelConfig.provider}
              onValueChange={handleProviderChange}
            >
              <SelectTrigger className="w-[220px]">
                <SelectValue placeholder="Оберіть джерело" />
              </SelectTrigger>
              <SelectContent className="max-h-64 overflow-y-auto">
                <SelectItem value="builtin-ai">Вбудована модель</SelectItem>
                <SelectItem value="ollama">Ollama на цьому Mac</SelectItem>
              </SelectContent>
            </Select>

        </SettingsRow>

        {/* Ollama in the same rows as the built-in models: its address, then one row per model */}
        {modelConfig.provider === 'ollama' && (
          <SettingsRow
            label="Адреса Ollama"
            htmlFor="ollama-endpoint"
            sub={
              endpointValidationState === 'invalid' ? (
                <span className="model-problem">Адреса має починатися з http:// або https://</span>
              ) : (
                'Порожнє поле: звичайна адреса на цьому Mac'
              )
            }
          >
            <input
              id="ollama-endpoint"
              type="text"
              className="w-[220px]"
              value={ollamaEndpoint}
              placeholder="http://localhost:11434"
              spellCheck={false}
              autoComplete="off"
              autoCorrect="off"
              autoCapitalize="off"
              onChange={(e) => {
                setOllamaEndpoint(e.target.value);
                // The list of another address is not this one's
                if (e.target.value.trim() !== lastFetchedEndpoint.trim()) {
                  setModels([]);
                  setError('');
                }
              }}
            />
            <button type="button" className="settings-button disabled:opacity-60" onClick={() => fetchOllamaModels()} disabled={isLoadingOllama}>
              {isLoadingOllama ? 'Оновлення…' : 'Оновити список'}
            </button>
          </SettingsRow>
        )}

        {modelConfig.provider === 'ollama' &&
          (isLoadingOllama ? (
            <SettingsRow label={<span className="settings-sub">Отримання списку моделей…</span>} />
          ) : ollamaEndpointChanged ? (
            <SettingsRow label="Адресу змінено" sub="Натисніть «Оновити список», щоб побачити моделі за новою адресою" />
          ) : models.length > 0 ? (
            models.map((model) => {
              const chosen = modelConfig.model === model.name;
              const downloading = isDownloading(model.name);
              return (
                <ModelRow
                  key={model.id || model.name}
                  name={model.name}
                  note={ollamaSizeText(model.size)}
                  state={downloading ? 'downloading' : chosen ? 'used' : 'ready'}
                  progress={getProgress(model.name)}
                  onUse={() => {
                    // In Settings a choice takes effect at once; the meeting's window saves on «Зберегти»
                    if (layout === 'inline') void handleSave({ ...modelConfig, provider: 'ollama', model: model.name });
                    else setModelConfig((prev: ModelConfig) => ({ ...prev, model: model.name }));
                  }}
                />
              );
            })
          ) : ollamaNotInstalled ? (
            <SettingsRow label="Ollama не запущено" sub="Встановіть або запустіть Ollama на цьому Mac, потім натисніть «Оновити список»">
              <button type="button" className="settings-button" onClick={() => invoke('open_external_url', { url: 'https://ollama.com/download' })}>
                Сторінка Ollama
              </button>
            </SettingsRow>
          ) : (
            <ModelRow
              name="gemma3:12b"
              recommended
              note="Моделей Ollama на цьому Mac ще немає · ≈ 8 ГБ"
              state={isDownloading('gemma3:12b') ? 'downloading' : 'missing'}
              progress={getProgress('gemma3:12b')}
              onDownload={() => void downloadRecommendedModel()}
            />
          ))}

        {/* Built-in AI Models Section */}
        {modelConfig.provider === 'builtin-ai' && (
            <BuiltInModelManager
              selectedModel={modelConfig.model}
              layout={layout}
              onModelSelect={(model) =>
                setModelConfig((prev: ModelConfig) => ({ ...prev, model }))
              }
              // In Settings «Вибрати» takes effect at once, like every other
              // setting; the meeting's window closes on «Зберегти»
              onModelChosen={layout === 'inline' ? (model) => handleSave({ ...modelConfig, provider: 'builtin-ai', model }) : undefined}
            />
        )}

        {(layout === 'dialog' || unsaved) && (
          <div className="settings-block flex justify-end">
            <button type="button" className="sheet-btn sheet-btn-blue" onClick={() => handleSave()} disabled={isDoneDisabled}>
              Зберегти
            </button>
          </div>
        )}
      </div>
    </div>
  );
}
