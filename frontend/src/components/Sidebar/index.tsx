'use client';

import React, { useState, useMemo, useEffect, useCallback, useRef } from 'react';
import { Settings, Home, Trash2, Pencil, SearchIcon, X, FileText, CalendarDays, BookText, PanelLeft, Flag, Pause } from 'lucide-react';
import { useRouter, usePathname } from 'next/navigation';
import { useSidebar } from './SidebarProvider';
import type { CurrentMeeting } from '@/components/Sidebar/SidebarProvider';
import { confirmNative } from '@/lib/confirm';
import { ModelConfig } from '@/components/ModelSettingsModal';
import { TranscriptModelProps } from '@/components/TranscriptSettings';
import { invoke } from '@tauri-apps/api/core';
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '@/components/ui/tooltip';
import { toast } from '@/lib/notice';
import { useRecordingState } from '@/contexts/RecordingStateContext';

import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogTitle,
} from "@/components/ui/dialog"

import { MessageToast } from '../MessageToast';
import { RENAME_MEETING_EVENT, DELETE_MEETING_EVENT, openAttentionRecords } from '@/lib/meetingEvents';
import { openRecordAt, recordStatus, refreshRecordStates, useRecordStates, withApproval, type RecordStatus } from '@/lib/recordState';
import { StatusIconOf } from '@/components/RecordStatus';
import { Input } from '../ui/input';
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput } from '../ui/input-group';
import { popupNativeMenu } from '@/lib/nativeMenu';
import { openFeedback } from '@/lib/feedback';
import { openSettings } from '@/lib/settingsWindow';
import { clockText, useRecordingClock } from '@/lib/recordingClock';
import { plural } from '@/lib/plural';
import { SidebarResizeHandle } from './ResizeHandle';

// One grid for every row of the open sidebar (globals.css .sidebar-row):
// icons 18 pt with a 1.5 line, as in Finder and Mail
const SIDEBAR_STROKE = 1.5;

/** The recording capsule in the sidebar (time + «Завершити»); off since the top row shows the recording */
const SIDEBAR_RECORDING = false;

/** Most meetings «Потребують уваги» lists here; the rest are on «Сьогодні» */
const WAITING_LIMIT = 5;


interface SidebarItem {
  id: string;
  title: string;
  type: 'folder' | 'file';
  children?: SidebarItem[];
}

const Sidebar: React.FC = () => {
  const router = useRouter();
  const pathname = usePathname();
  const {
    currentMeeting,
    setCurrentMeeting,
    sidebarItems,
    isCollapsed,
    toggleCollapse,
    searchTranscripts,
    searchResults,
    isSearching,
    meetings,
    setMeetings,
    serverAddress
  } = useSidebar();

  // Get recording state from RecordingStateContext (single source of truth)
  const { isRecording, isPaused, activeDuration, isStopping, isProcessing, isSaving } = useRecordingState();
  const finishing = isStopping || isProcessing || isSaving;
  // The time on the recording capsule: the core's count, running on in between
  const [recordSeconds, setRecordSeconds] = useRecordingClock(isRecording && !isPaused, isRecording ? activeDuration : null);
  useEffect(() => {
    if (!isRecording) setRecordSeconds(0);
    else if (activeDuration != null) setRecordSeconds(activeDuration);
  }, [activeDuration, isRecording]); // eslint-disable-line react-hooks/exhaustive-deps
  const [expandedFolders, setExpandedFolders] = useState<Set<string>>(new Set(['meetings']));
  const [searchQuery, setSearchQuery] = useState<string>('');
  const [showModelSettings, setShowModelSettings] = useState(false);
  const [modelConfig, setModelConfig] = useState<ModelConfig>({
    provider: 'ollama',
    model: '',
    whisperModel: '',
    apiKey: null,
    ollamaEndpoint: null
  });
  const [transcriptModelConfig, setTranscriptModelConfig] = useState<TranscriptModelProps>({
    provider: 'localWhisper',
    model: 'large-v3',
  });
  const [settingsSaveSuccess, setSettingsSaveSuccess] = useState<boolean | null>(null);

  // State for edit modal
  const [editModalState, setEditModalState] = useState<{ isOpen: boolean; meetingId: string | null; currentTitle: string }>({
    isOpen: false,
    meetingId: null,
    currentTitle: ''
  });
  const [editingTitle, setEditingTitle] = useState<string>('');

  // Ensure 'meetings' folder is always expanded
  useEffect(() => {
    if (!expandedFolders.has('meetings')) {
      const newExpanded = new Set(expandedFolders);
      newExpanded.add('meetings');
      setExpandedFolders(newExpanded);
    }
  }, [expandedFolders]);

  // useEffect(() => {
  //   if (settingsSaveSuccess !== null) {
  //     const timer = setTimeout(() => {
  //       setSettingsSaveSuccess(null);
  //     }, 3000);
  //   }
  // }, [settingsSaveSuccess]);



  useEffect(() => {
    // Note: Don't set hardcoded defaults - let DB be the source of truth
    const fetchModelConfig = async () => {
      // Only make API call if serverAddress is loaded
      if (!serverAddress) {
        console.log('Waiting for server address to load before fetching model config');
        return;
      }

      try {
        const data = await invoke('api_get_model_config') as any;
        if (data && data.provider !== null) {
          setModelConfig(data);
        }
      } catch (error) {
        console.error('Failed to fetch model config:', error);
      }
    };

    fetchModelConfig();
  }, [serverAddress]);


  useEffect(() => {
    // Note: Don't set hardcoded defaults - let DB be the source of truth
    const fetchTranscriptSettings = async () => {
      // Only make API call if serverAddress is loaded
      if (!serverAddress) {
        console.log('Waiting for server address to load before fetching transcript settings');
        return;
      }

      try {
        const data = await invoke('api_get_transcript_config') as any;
        if (data && data.provider !== null) {
          setTranscriptModelConfig(data);
        }
      } catch (error) {
        console.error('Failed to fetch transcript settings:', error);
      }
    };
    fetchTranscriptSettings();
  }, [serverAddress]);

  // Listen for model config updates from other components
  useEffect(() => {
    const setupListener = async () => {
      const { listen } = await import('@tauri-apps/api/event');
      const unlisten = await listen<ModelConfig>('model-config-updated', (event) => {
        console.log('Sidebar received model-config-updated event:', event.payload);
        setModelConfig(event.payload);
      });

      return unlisten;
    };

    let cleanup: (() => void) | undefined;
    setupListener().then(fn => cleanup = fn);

    return () => {
      cleanup?.();
    };
  }, []);



  // Handle model config save
  const handleSaveModelConfig = async (config: ModelConfig) => {
    try {
      await invoke('api_save_model_config', {
        provider: config.provider,
        model: config.model,
        whisperModel: config.whisperModel,
        apiKey: config.apiKey,
        ollamaEndpoint: config.ollamaEndpoint,
      });

      setModelConfig(config);
      console.log('Model config saved successfully');
      setSettingsSaveSuccess(true);

      // Emit event to sync other components
      const { emit } = await import('@tauri-apps/api/event');
      await emit('model-config-updated', config);

      // Track settings change
    } catch (error) {
      console.error('Error saving model config:', error);
      setSettingsSaveSuccess(false);
    }
  };

  const handleSaveTranscriptConfig = async (updatedConfig?: TranscriptModelProps) => {
    try {
      const configToSave = updatedConfig || transcriptModelConfig;
      const payload = {
        provider: configToSave.provider,
        model: configToSave.model,
        apiKey: configToSave.apiKey ?? null
      };
      console.log('Saving transcript config with payload:', payload);

      await invoke('api_save_transcript_config', {
        provider: payload.provider,
        model: payload.model,
        apiKey: payload.apiKey,
      });


      setSettingsSaveSuccess(true);
    } catch (error) {
      console.error('Failed to save transcript config:', error);
      setSettingsSaveSuccess(false);
    }
  };

  // Handle search input changes
  const handleSearchChange = useCallback(async (value: string) => {
    setSearchQuery(value);

    // If search query is empty, just return to normal view
    if (!value.trim()) return;

    // Search through transcripts
    await searchTranscripts(value);

    // Make sure the meetings folder is expanded when searching
    if (!expandedFolders.has('meetings')) {
      const newExpanded = new Set(expandedFolders);
      newExpanded.add('meetings');
      setExpandedFolders(newExpanded);
    }
  }, [expandedFolders, searchTranscripts]);

  // Combine search results with sidebar items
  const filteredSidebarItems = useMemo(() => {
    if (!searchQuery.trim()) return sidebarItems;

    // If we have search results, highlight matching meetings
    if (searchResults.length > 0) {
      // Get the IDs of meetings that matched in transcripts
      const matchedMeetingIds = new Set(searchResults.map(result => result.id));

      return sidebarItems
        .map(folder => {
          // Always include folders in the results
          if (folder.type === 'folder') {
            if (!folder.children) return folder;

            // Filter children based on search results or title match
            const filteredChildren = folder.children.filter(item => {
              // Include if the meeting ID is in our search results
              if (matchedMeetingIds.has(item.id)) return true;

              // Or if the title matches the search query
              return item.title.toLowerCase().includes(searchQuery.toLowerCase());
            });

            return {
              ...folder,
              children: filteredChildren
            };
          }

          // For non-folder items, check if they match the search
          return (matchedMeetingIds.has(folder.id) ||
            folder.title.toLowerCase().includes(searchQuery.toLowerCase()))
            ? folder : undefined;
        })
        .filter((item): item is SidebarItem => item !== undefined); // Type-safe filter
    } else {
      // Fall back to title-only filtering if no transcript results
      return sidebarItems
        .map(folder => {
          // Always include folders in the results
          if (folder.type === 'folder') {
            if (!folder.children) return folder;

            // Filter children based on search query
            const filteredChildren = folder.children.filter(item =>
              item.title.toLowerCase().includes(searchQuery.toLowerCase())
            );

            return {
              ...folder,
              children: filteredChildren
            };
          }

          // For non-folder items, check if they match the search
          return folder.title.toLowerCase().includes(searchQuery.toLowerCase()) ? folder : undefined;
        })
        .filter((item): item is SidebarItem => item !== undefined); // Type-safe filter
    }
  }, [sidebarItems, searchQuery, searchResults, expandedFolders]);


  const handleDelete = async (itemId: string) => {
    try {
      const { invoke } = await import('@tauri-apps/api/core');
      // folder: «trashed» (in the Trash), «missing» (none on disk) or «kept» (left where it is)
      const result = await invoke<{ folder?: string } | null>('api_delete_meeting', {
        meetingId: itemId,
      });
      const updatedMeetings = meetings.filter((m: CurrentMeeting) => m.id !== itemId);
      setMeetings(updatedMeetings);

      if (result?.folder === 'kept') {
        toast.warning('Запис видалено, але папку зі звуком не переміщено в Кошик', {
          description: 'Її можна видалити у Finder, у папці записів.',
        });
      } else {
        toast.success('Запис видалено', {
          description: result?.folder === 'trashed' ? 'Папку зі звуком переміщено в Кошик.' : 'Стенограму та документ видалено.',
        });
      }

      // If deleting the active meeting, navigate to home
      if (currentMeeting?.id === itemId) {
        setCurrentMeeting({ id: 'intro-call', title: 'Новий запис' });
        router.push('/');
      }
    } catch (error) {
      console.error('Failed to delete meeting:', error);
      toast.error("Не вдалося видалити запис", {
        description: error instanceof Error ? error.message : String(error)
      });
    }
  };

  const askDelete = async (itemId: string) => {
    if (await confirmNative('Видалити запис?', 'Стенограму та документ буде видалено, а папку зі звуком переміщено в Кошик.', 'Видалити')) {
      handleDelete(itemId);
    }
  };

  // Handle modal editing of meeting names
  const handleEditStart = (meetingId: string, currentTitle: string) => {
    setEditModalState({
      isOpen: true,
      meetingId: meetingId,
      currentTitle: currentTitle
    });
    setEditingTitle(currentTitle);
  };

  const handleEditConfirm = async () => {
    const newTitle = editingTitle.trim();
    const meetingId = editModalState.meetingId;

    if (!meetingId) return;

    // Prevent empty titles
    if (!newTitle) {
      toast.error("Назва не може бути порожньою");
      return;
    }

    try {
      await invoke('api_save_meeting_title', {
        meetingId: meetingId,
        title: newTitle,
      });

      // Update local state
      const updatedMeetings = meetings.map((m: CurrentMeeting) =>
        m.id === meetingId ? { ...m, title: newTitle } : m
      );
      setMeetings(updatedMeetings);

      // Update current meeting if it's the one being edited
      if (currentMeeting?.id === meetingId) {
        setCurrentMeeting({ id: meetingId, title: newTitle });
      }

      // Track the edit

      toast.success("Назву змінено");

      // Close modal and reset state
      setEditModalState({ isOpen: false, meetingId: null, currentTitle: '' });
      setEditingTitle('');
    } catch (error) {
      console.error('Failed to update meeting title:', error);
      toast.error("Не вдалося змінити назву", {
        description: error instanceof Error ? error.message : String(error)
      });
    }
  };

  const handleEditCancel = () => {
    setEditModalState({ isOpen: false, meetingId: null, currentTitle: '' });
    setEditingTitle('');
  };

  const toggleFolder = (folderId: string) => {
    // Normal toggle behavior for all folders
    const newExpanded = new Set(expandedFolders);
    if (newExpanded.has(folderId)) {
      newExpanded.delete(folderId);
    } else {
      newExpanded.add(folderId);
    }
    setExpandedFolders(newExpanded);
  };

  // Expose setShowModelSettings to window for Rust tray to call
  useEffect(() => {
    (window as any).openSettings = () => {
      setShowModelSettings(true);
    };

    // Cleanup on unmount
    return () => {
      delete (window as any).openSettings;
    };
  }, []);

  const findMatchingSnippet = (itemId: string) => {
    if (!searchQuery.trim() || !searchResults.length) return null;
    return searchResults.find(result => result.id === itemId);
  };

  // The Протоколи screen asks the sidebar to open its rename / delete dialogs
  useEffect(() => {
    const onRename = (e: Event) => {
      const { id, title } = (e as CustomEvent<{ id: string; title: string }>).detail;
      handleEditStart(id, title);
    };
    const onDelete = (e: Event) => {
      const { id } = (e as CustomEvent<{ id: string }>).detail;
      askDelete(id);
    };
    window.addEventListener(RENAME_MEETING_EVENT, onRename);
    window.addEventListener(DELETE_MEETING_EVENT, onDelete);
    return () => {
      window.removeEventListener(RENAME_MEETING_EVENT, onRename);
      window.removeEventListener(DELETE_MEETING_EVENT, onDelete);
    };
  });

  const meetingItems: SidebarItem[] = filteredSidebarItems.find(item => item.id === 'meetings')?.children ?? [];
  // Under a recent meeting: what it needs next (lib/recordState)
  const { states: recordStates, progress: docProgress } = useRecordStates();
  useEffect(() => {
    refreshRecordStates();
  }, [meetings]);
  const statusOf = (id: string): RecordStatus | null => {
    const m = (meetings as CurrentMeeting[]).find((x) => x.id === id);
    return recordStatus(id, withApproval(recordStates[id], m?.status), docProgress);
  };
  const isSearchActive = searchQuery.trim().length > 0;
  // «Потребують уваги»: only meetings whose next step is the secretary's (as on «Сьогодні»)
  const waitingAll = meetingItems.filter(item => statusOf(item.id)?.needsAttention);
  const waitingItems = waitingAll.slice(0, WAITING_LIMIT);
  const waitingMore = waitingAll.length - waitingItems.length;

  // The window backdrop leaves a hole of this width for the glass (globals.css .window-backdrop)
  useEffect(() => {
    document.documentElement.style.setProperty('--sidebar-w', isCollapsed ? 'var(--sidebar-collapsed-w)' : 'var(--sidebar-open-w)');
  }, [isCollapsed]);

  // Exactly one item is highlighted, chosen by the current route
  const navItems = [
    { id: 'home', label: 'Сьогодні', icon: Home, href: '/', active: pathname === '/' },
    { id: 'protocols', label: 'Записи', icon: FileText, href: '/protocols', active: !!pathname?.startsWith('/protocols') || !!pathname?.startsWith('/meeting-details') },
    { id: 'calendar', label: 'Календар', icon: CalendarDays, href: '/calendar', active: !!pathname?.startsWith('/calendar') },
    { id: 'templates', label: 'Словник', icon: BookText, href: '/templates', active: !!pathname?.startsWith('/templates') },
  ].map(item => ({ ...item, onSelect: () => router.push(item.href) }));

  const openMeeting = (item: SidebarItem, atStep = false) => {
    setCurrentMeeting({ id: item.id, title: item.title });
    const step = atStep ? statusOf(item.id)?.action?.step : undefined;
    // Opens where the work is; «Оновити документ» itself stays a press on the page
    if (step) openRecordAt(router.push, item.id, step === 'transcript' ? 'transcript' : 'document');
    else router.push(`/meeting-details?id=${item.id}`);
  };

  // The same path as the floating island's and the menu bar's «Завершити запис»
  const finishRecording = () => {
    void invoke('island_action', { action: 'stop' }).catch((error) => toast.error(`${error}`));
  };
  // «Надіслати звіт…» (same name as in Довідка and «Про програму»): the moment is marked in the journal and the report form opens
  const reportProblem = () => {
    void invoke('api_journal_mark', { note: null, source: 'window' }).catch(() => {});
    openFeedback('problem');
  };

  const renderMeetingRow = (item: SidebarItem, withActions: boolean, atStep = false) => {
    const isActive = currentMeeting?.id === item.id && !!pathname?.includes('/meeting-details');
    const matchingResult = findMatchingSnippet(item.id);

    return (
      <div key={item.id} className="group">
        <div
          role="button"
          tabIndex={0}
          data-active={isActive}
          onClick={() => openMeeting(item, atStep)}
          onKeyDown={(e) => { if (e.key === 'Enter') openMeeting(item, atStep); }}
          onContextMenu={(e) => {
            if (!withActions) return;
            e.preventDefault();
            void popupNativeMenu([
              { text: 'Відкрити', action: () => openMeeting(item) },
              'separator',
              { text: 'Перейменувати', action: () => handleEditStart(item.id, item.title) },
              { text: 'Видалити…', action: () => askDelete(item.id) },
            ]);
          }}
          title={!withActions && statusOf(item.id) ? `${item.title}: ${statusOf(item.id)!.chip}` : undefined}
          className="nav-row sidebar-row"
        >
          {!withActions && (statusOf(item.id) ? (
            <span className={`rs-line rs-${statusOf(item.id)!.tone} flex`}>
              <StatusIconOf status={statusOf(item.id)!} className="sidebar-icon" strokeWidth={SIDEBAR_STROKE} />
            </span>
          ) : <span className="sidebar-icon" aria-hidden="true" />)}
          <span className="sidebar-title min-w-0 flex-1 truncate">{item.title}</span>
          {withActions && (
            <span className="flex items-center gap-0.5 opacity-0 group-hover:opacity-100 transition-opacity">
              <button
                type="button"
                onClick={(e) => { e.stopPropagation(); handleEditStart(item.id, item.title); }}
                className="p-1 rounded-md text-gray-500 hover:text-gray-900"
                aria-label="Перейменувати"
              >
                <Pencil className="w-3.5 h-3.5" />
              </button>
              <button
                type="button"
                onClick={(e) => { e.stopPropagation(); askDelete(item.id); }}
                className="p-1 rounded-md text-gray-500 hover:text-red-500"
                aria-label="Видалити"
              >
                <Trash2 className="w-3.5 h-3.5" />
              </button>
            </span>
          )}
        </div>
        {matchingResult && (
          <p className="ml-[34px] mr-2 mb-1 text-xs text-[color:var(--muted-text)] line-clamp-2">{matchingResult.matchContext}</p>
        )}
      </div>
    );
  };

  // While a recording runs: its time (opens the recording) and «Завершити»
  const renderRecordingCapsule = () => (
    <div className="sidebar-rec no-drag" data-paused={isPaused}>
      <button
        type="button"
        onClick={() => router.push('/')}
        className="flex min-w-0 flex-1 items-center gap-3 h-full pl-3 overflow-hidden"
        aria-label={isPaused ? 'Запис на паузі: відкрити' : 'Іде запис: відкрити'}
        title={isPaused ? 'Запис на паузі' : 'Іде запис'}
      >
        {isPaused
          ? <Pause className="w-2.5 h-2.5 flex-none fill-current" aria-hidden="true" />
          : <span className="sidebar-rec-dot" aria-hidden="true" />}
        <span className={`tabular-nums truncate ${isPaused ? 'text-[color:var(--muted-text)]' : ''}`}>{clockText(recordSeconds)}</span>
      </button>
      <button type="button" onClick={finishRecording} disabled={finishing} className="sidebar-rec-stop">
        {finishing ? 'Завершення…' : 'Завершити'}
      </button>
    </div>
  );

  // Recording starts on «Сьогодні» and «Записи» (one place for the main
  // action); the sidebar only shows a running recording, so it can be seen
  // and stopped from any other page. On the recording page itself («/» while
  // recording) its toolbar already has the time and «Завершити запис», so the
  // capsule is left out there rather than shown twice
  // 14.12: a running recording is shown in the top row of every page («Іде запис 12:48 ›»), not here
  const showRecordingCapsule = SIDEBAR_RECORDING && isRecording && pathname !== '/';
  const renderNewRecord = () => (showRecordingCapsule ? renderRecordingCapsule() : null);

  // Narrowed to its icons, the panel keeps the open panel's rows: the search
  // field becomes a 28 pt capsule with its glass on the same row, so every
  // icon stays at the height it has with the labels (only the labels go)
  const focusSearchOnOpen = useRef(false);
  const openSearch = () => {
    focusSearchOnOpen.current = true;
    toggleCollapse();
  };

  const renderCollapsed = () => (
    <TooltipProvider>
      <div className="flex flex-col items-center px-3 pb-3 pt-2 flex-1 min-h-0">
        {/* Its toggle is in the page's top row (PageHeader CollapsedSidebarToggle) */}
        {showRecordingCapsule && (
          <Tooltip>
            <TooltipTrigger asChild>
              <button type="button" onClick={() => router.push('/')} className="icon-btn mb-3" aria-label={isPaused ? 'Запис на паузі: відкрити' : 'Іде запис: відкрити'}>
                {isPaused
                  ? <Pause className="w-3.5 h-3.5 fill-current" aria-hidden="true" />
                  : <span className="sidebar-rec-dot" aria-hidden="true" />}
              </button>
            </TooltipTrigger>
            <TooltipContent side="right">
              <p>{`${isPaused ? 'Запис на паузі' : 'Іде запис'} · ${clockText(recordSeconds)}`}</p>
            </TooltipContent>
          </Tooltip>
        )}
        <Tooltip>
          <TooltipTrigger asChild>
            <button type="button" onClick={openSearch} className="sidebar-search rail-search no-drag mb-3" aria-label="Пошук у записах">
              <SearchIcon className="sidebar-search-icon text-gray-500" strokeWidth={SIDEBAR_STROKE} />
            </button>
          </TooltipTrigger>
          <TooltipContent side="right"><p>Пошук у записах</p></TooltipContent>
        </Tooltip>
        <nav aria-label="Навігація" className="flex w-full flex-col items-center gap-0.5">
          {navItems.map(({ id, label, icon: Icon, active, onSelect }) => (
            <Tooltip key={id}>
              <TooltipTrigger asChild>
                <button
                  type="button"
                  data-active={active}
                  onClick={onSelect}
                  className="icon-btn"
                  aria-label={label}
                >
                  <Icon className="sidebar-icon" strokeWidth={SIDEBAR_STROKE} />
                </button>
              </TooltipTrigger>
              <TooltipContent side="right"><p>{label}</p></TooltipContent>
            </Tooltip>
          ))}
        </nav>
        <div className="mt-auto flex w-full flex-col items-center gap-0.5">
          <Tooltip>
            <TooltipTrigger asChild>
              <button type="button" onClick={reportProblem} className="icon-btn" aria-label="Надіслати звіт…">
                <Flag className="sidebar-icon" strokeWidth={SIDEBAR_STROKE} />
              </button>
            </TooltipTrigger>
            <TooltipContent side="right"><p>Надіслати звіт…</p></TooltipContent>
          </Tooltip>
          <Tooltip>
            <TooltipTrigger asChild>
              <button type="button" onClick={() => openSettings()} className="icon-btn" aria-label="Налаштування">
                <Settings className="sidebar-icon" strokeWidth={SIDEBAR_STROKE} />
              </button>
            </TooltipTrigger>
            <TooltipContent side="right"><p>Налаштування… ⌘,</p></TooltipContent>
          </Tooltip>
        </div>
      </div>
    </TooltipProvider>
  );

  const renderExpanded = () => (
    <div className="flex flex-col flex-1 min-h-0 px-3 pb-3 pt-2">
      {showRecordingCapsule && <div className="mb-3">{renderNewRecord()}</div>}

      <label className="sidebar-search no-drag flex items-center mb-3">
        <SearchIcon className="sidebar-search-icon text-gray-500 flex-shrink-0" strokeWidth={SIDEBAR_STROKE} />
        <input
          ref={(el) => {
            // Opened from the narrowed panel's search capsule: the field takes the typing
            if (el && focusSearchOnOpen.current) {
              focusSearchOnOpen.current = false;
              el.focus();
            }
          }}
          type="search"
          value={searchQuery}
          onChange={(e) => handleSearchChange(e.target.value)}
          placeholder="Пошук у записах"
          aria-label="Пошук у записах"
          autoComplete="off"
          autoCorrect="off"
          autoCapitalize="off"
          spellCheck={false}
          className="flex-1 min-w-0 bg-transparent text-[13px] outline-none placeholder:text-gray-500"
        />
        {searchQuery && (
          <button type="button" onClick={() => handleSearchChange('')} className="text-gray-500 hover:text-gray-900" aria-label="Очистити пошук">
            <X className="w-3.5 h-3.5" />
          </button>
        )}
      </label>

      {!isSearchActive && (
        <nav aria-label="Навігація" className="flex flex-col gap-0.5">
          {navItems.map(({ id, label, icon: Icon, active, onSelect }) => (
            <button key={id} type="button" data-active={active} onClick={onSelect} className="nav-row sidebar-row">
              <Icon className="sidebar-icon" strokeWidth={SIDEBAR_STROKE} />
              <span className="truncate">{label}</span>
            </button>
          ))}
        </nav>
      )}

      <div className="flex flex-col flex-1 min-h-0 mt-4">
        {isSearchActive ? (
          <>
            <span className="sidebar-section">{isSearching ? 'Пошук…' : 'Результати пошуку'}</span>
            <div className="flex-1 min-h-0 overflow-y-auto custom-scrollbar flex flex-col gap-0.5">
              {meetingItems.length === 0 && !isSearching && (
                <p className="pl-[34px] pr-2 py-1 text-[13px] text-[color:var(--muted-text)]">Нічого не знайдено</p>
              )}
              {meetingItems.map(item => renderMeetingRow(item, false))}
            </div>
          </>
        ) : (
          waitingItems.length > 0 && (
            <>
              <span className="sidebar-section">Потребують уваги</span>
              <div className="flex-1 min-h-0 overflow-y-auto custom-scrollbar flex flex-col gap-0.5">
                {waitingItems.map(item => renderMeetingRow(item, false, true))}
                {waitingMore > 0 && (
                  <button type="button" onClick={() => openAttentionRecords(router)} className="nav-row sidebar-row sidebar-more">
                    {`Ще ${waitingMore} ${plural(waitingMore, 'запис', 'записи', 'записів')}`}
                  </button>
                )}
              </div>
            </>
          )
        )}
      </div>

      <div className="flex flex-col gap-0.5 pt-2">
        <button type="button" onClick={reportProblem} className="nav-row sidebar-row">
          <Flag className="sidebar-icon" strokeWidth={SIDEBAR_STROKE} aria-hidden="true" />
          <span className="truncate">Надіслати звіт…</span>
        </button>
        <button type="button" onClick={() => openSettings()} className="nav-row sidebar-row">
          <Settings className="sidebar-icon" strokeWidth={SIDEBAR_STROKE} aria-hidden="true" />
          <span className="truncate">Налаштування…</span>
          <span className="sidebar-key">⌘,</span>
        </button>
      </div>
    </div>
  );

  return (
    <>
    <aside
      className="sidebar fixed z-40 flex flex-col transition-[width] duration-200"
      style={{ width: isCollapsed ? 'var(--sidebar-collapsed-w)' : 'var(--sidebar-open-w)' }}
    >
      {/* Clean strip for the window buttons; only the panel toggle sits at its right.
          With the unified toolbar (window_shape.rs) macOS puts the buttons'
          centre 26 pt from the window top: 8 pt inset + 18 = the strip's centre
          (edge to edge on macOS 27 the strip is 52 high, globals.css) */}
      <div className="titlebar h-[36px] flex-shrink-0 flex items-center justify-end px-2" data-tauri-drag-region>
        {!isCollapsed && (
          <button type="button" onClick={toggleCollapse} className="no-drag icon-btn-sm" aria-label="Згорнути бічну панель">
            <PanelLeft className="w-4 h-4" strokeWidth={SIDEBAR_STROKE} />
          </button>
        )}
      </div>

      {isCollapsed ? renderCollapsed() : renderExpanded()}

      {/* Edit Meeting Title Modal */}
      <Dialog open={editModalState.isOpen} onOpenChange={(open) => {
        if (!open) handleEditCancel();
      }}>
        <DialogContent className="sm:max-w-[425px]">
          <DialogTitle>Перейменувати запис</DialogTitle>
          <div>
            <div>
              <div>
                <label htmlFor="meeting-title" className="mb-1.5 block text-[13px] text-[color:var(--muted-text)]">
                  Назва
                </label>
                <input
                  id="meeting-title"
                  type="text"
                  value={editingTitle}
                  onChange={(e) => setEditingTitle(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') {
                      handleEditConfirm();
                    } else if (e.key === 'Escape') {
                      handleEditCancel();
                    }
                  }}
                  className="field w-full"
                  placeholder="Назва запису"
                  autoFocus
                />
              </div>
            </div>
          </div>
          <DialogFooter>
            <button
              onClick={handleEditCancel}
              className="secondary-button ctl-28"
            >
              Скасувати
            </button>
            <button
              onClick={handleEditConfirm}
              className="accent-button ctl-28"
            >
              Зберегти
            </button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </aside>
    {!isCollapsed && <SidebarResizeHandle />}
    </>
  );
};

export default Sidebar;
