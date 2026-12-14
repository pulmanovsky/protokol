'use client';

import React, { useState, useEffect, Suspense } from 'react';
import { SlidersHorizontal, Mic, CalendarDays, AudioLines, FileText, HardDrive, Info as InfoIcon, ChevronLeft } from 'lucide-react';
import { invoke, whenSettled } from '@/lib/settingsInvoke';
import { useRouter, useSearchParams } from 'next/navigation';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { TranscriptSettings } from '@/components/TranscriptSettings';
import { RecordingSettings } from '@/components/RecordingSettings';
import { GeneralSettings } from '@/components/settings/GeneralSettings';
import { StorageSettings } from '@/components/settings/StorageSettings';
import { MemorySettings } from '@/components/settings/MemorySettings';
import { PrivacySettings } from '@/components/settings/PrivacySettings';
import { CitadelSettings } from '@/components/settings/CitadelSettings';
import { MeetSettings } from '@/components/settings/MeetSettings';
import { SummaryModelSettings } from '@/components/SummaryModelSettings';
import { ClickWordRow, WordHighlightRow } from '@/components/PreferenceSettings';
import { SettingsGroup } from '@/components/settings/SettingsGroup';
import { CalendarSettings } from '@/components/CalendarSettings';
import { NotificationsSettings } from '@/components/NotificationsSettings';
import { About } from '@/components/About';
import { DocumentTemplatesSettings } from '@/components/DocumentTemplatesSettings';
import { AppearanceSettings } from '@/components/AppearanceSettings';
import { useConfig } from '@/contexts/ConfigContext';
import { LearningHistory } from '@/components/learning/LearningHistory';
import { LearningQuality } from '@/components/learning/LearningQuality';
import { SETTINGS_OPEN_EVENT, openInMain } from '@/lib/settingsWindow';

/**
 * «Налаштування»: a window of their own with seven tabs on top, as in Mail
 * and Safari (0.4.19; it was twelve sections in a second sidebar). Every
 * setting has one place; links from other screens use the names below or
 * the older ones in OLD_SECTIONS.
 */
const SECTIONS = [
  { value: 'general', label: 'Загальні', icon: SlidersHorizontal },
  { value: 'recording', label: 'Запис', icon: Mic },
  { value: 'meetings', label: 'Наради', icon: CalendarDays },
  { value: 'transcription', label: 'Стенограма', icon: AudioLines },
  { value: 'document', label: 'Документ', icon: FileText },
  { value: 'data', label: 'Дані', icon: HardDrive },
  { value: 'about', label: 'Про програму', icon: InfoIcon },
] as const;

type SectionValue = (typeof SECTIONS)[number]['value'];

/** Where the sections of 0.4.18 and older went (links from other screens, ?tab= too) */
const OLD_SECTIONS: Record<string, SectionValue> = {
  notifications: 'general',
  appearance: 'general',
  beta: 'general',
  meet: 'meetings',
  calendar: 'meetings',
  memory: 'transcription',
  Transcriptionmodels: 'transcription',
  summaryModels: 'document',
  protocol: 'document',
  types: 'document',
  storage: 'data',
  privacy: 'data',
};

function sectionOf(name: string | null): SectionValue | null {
  if (!name) return null;
  if (SECTIONS.some((s) => s.value === name)) return name as SectionValue;
  return OLD_SECTIONS[name] ?? null;
}

// Pages inside a tab (?view=…), with «‹ tab» above their title
const VIEWS: Record<string, { section: SectionValue; title: string }> = {
  history: { section: 'transcription', title: 'Історія донавчання' },
  quality: { section: 'transcription', title: 'Якість розпізнавання' },
};

const LAST_TAB_KEY = 'protokol-settings-tab';

/** Longest a tab stays hidden while its data comes in; slower values then fill their rows */
const REVEAL_MAX_MS = 500;

/**
 * A tab appears whole: hidden until the data its parts asked for on opening
 * is in and drawn (usually a few tens of ms), not part now and the rest a
 * moment later. The effect runs after its children's, so their first calls
 * are already under way.
 */
function WholeSection({ children }: { children: React.ReactNode }) {
  const [shown, setShown] = useState(false);
  useEffect(() => whenSettled(() => setShown(true), REVEAL_MAX_MS), []);
  return (
    <div className={`settings-pane w-full flex flex-col gap-5 pb-5 ${shown ? '' : 'invisible'}`} aria-busy={!shown}>
      {children}
    </div>
  );
}

export default function SettingsPage() {
  return (
    <Suspense fallback={null}>
      <SettingsContent />
    </Suspense>
  );
}

function SettingsContent() {
  const searchParams = useSearchParams();
  const router = useRouter();
  const viewName = searchParams.get('view');
  const requested = sectionOf(searchParams.get('section') ?? searchParams.get('tab'));
  // «Протокол → Перевірити оновлення…» opens «Про програму» with ?check=1
  const checkNow = searchParams.get('check') === '1';
  const { transcriptModelConfig, setTranscriptModelConfig } = useConfig();
  const [active, setActive] = useState<SectionValue>('general');

  // The tab asked for, or the one open last time (as macOS settings windows do)
  useEffect(() => {
    if (requested) {
      setActive(requested);
      return;
    }
    try {
      const last = sectionOf(localStorage.getItem(LAST_TAB_KEY));
      if (last) setActive(last);
    } catch {
      // the first tab
    }
  }, [requested]);

  useEffect(() => {
    try {
      localStorage.setItem(LAST_TAB_KEY, active);
    } catch {
      // not kept
    }
  }, [active]);

  // ⌘, or a link elsewhere while this window is open: the tab it asked for
  useEffect(() => {
    const onOpen = (e: Event) => {
      const q = String((e as CustomEvent<string>).detail ?? '');
      if (q) router.replace(`/settings?${q}`);
    };
    window.addEventListener(SETTINGS_OPEN_EVENT, onOpen);
    return () => window.removeEventListener(SETTINGS_OPEN_EVENT, onOpen);
  }, [router]);

  // Load saved transcript configuration on mount
  useEffect(() => {
    const loadTranscriptConfig = async () => {
      try {
        const config = (await invoke('api_get_transcript_config')) as any;
        if (config) {
          setTranscriptModelConfig({
            provider: config.provider || 'localWhisper',
            model: config.model || 'large-v3',
            apiKey: config.apiKey || null,
          });
        }
      } catch (error) {
        console.error('Failed to load transcript config:', error);
      }
    };
    loadTranscriptConfig();
  }, [setTranscriptModelConfig]);

  const current = SECTIONS.find((s) => s.value === active)!;
  const view = viewName && VIEWS[viewName]?.section === active ? VIEWS[viewName] : null;

  // The window is titled by its tab, as in macOS
  useEffect(() => {
    const title = view ? view.title : current.label;
    document.title = title;
    getCurrentWindow()
      .setTitle(title)
      .catch(() => {});
  }, [current.label, view]);

  const pick = (value: SectionValue) => {
    if (viewName || searchParams.get('section')) router.replace(`/settings?section=${value}`);
    setActive(value);
  };

  return (
    <div className="h-screen min-h-0 flex flex-col relative">
      {/* Glass only here, on the controls: the tabs float over the content, which scrolls under them */}
      <header data-tauri-drag-region className="settings-tabs-bar absolute inset-x-0 top-0 z-10">
        {/* The title on the line of the window buttons (their centre is 16 pt down, measured on macOS 26) */}
        <div data-tauri-drag-region className="h-[32px] flex items-center justify-center">
          <span data-tauri-drag-region className="text-[13px] font-semibold text-gray-900">
            {view ? view.title : current.label}
          </span>
        </div>
        <nav aria-label="Розділи налаштувань" role="tablist" className="flex justify-center gap-1 px-5 pb-1.5 pt-0.5">
          {SECTIONS.map(({ value, label, icon: Icon }) => (
            <button
              key={value}
              type="button"
              role="tab"
              aria-selected={active === value}
              data-active={active === value}
              onClick={() => pick(value)}
              className="settings-tab"
            >
              <Icon className="w-[22px] h-[22px]" strokeWidth={1.6} aria-hidden="true" />
              <span>{label}</span>
            </button>
          ))}
        </nav>
      </header>

      {/* The only scroll container in this window */}
      <div className="flex-1 min-h-0 overflow-y-auto overflow-x-hidden custom-scrollbar px-5 pt-[100px]" key={`${active}-${view?.title ?? ''}`}>
        <WholeSection>
          {view && (
            <>
              <button
                type="button"
                className="self-start ml-3 -mb-3 inline-flex h-7 items-center gap-1 rounded-lg px-1 text-[13px] text-[color:var(--blue)] hover:bg-[var(--hover)]"
                onClick={() => router.push(`/settings?section=${view.section}`)}
              >
                <ChevronLeft className="w-4 h-4" aria-hidden="true" />
                {current.label}
              </button>
              <h2 className="settings-title">{view.title}</h2>
              {viewName === 'history' && <LearningHistory />}
              {viewName === 'quality' && <LearningQuality />}
            </>
          )}
          {!view && active === 'general' && (
            <>
              <GeneralSettings />
              <AppearanceSettings />
              <NotificationsSettings part="background" />
            </>
          )}
          {!view && active === 'recording' && (
            <>
              <RecordingSettings />
              <NotificationsSettings part="recording" />
              <PrivacySettings part="screen" />
            </>
          )}
          {!view && active === 'meetings' && (
            <>
              <CalendarSettings />
              <NotificationsSettings part="meeting" />
              <MeetSettings />
            </>
          )}
          {!view && active === 'transcription' && (
            <>
              <TranscriptSettings transcriptModelConfig={transcriptModelConfig} setTranscriptModelConfig={setTranscriptModelConfig} />
              <MemorySettings part="transcription" />
              <SettingsGroup title="Перегляд і прослуховування">
                <WordHighlightRow />
                <ClickWordRow />
              </SettingsGroup>
              <p className="settings-help">
                Слова, люди і правила виправлень зібрані в одному місці:{' '}
                <button type="button" className="text-[color:var(--blue)] hover:underline" onClick={() => openInMain('/templates')}>
                  «Словник» у головному вікні.
                </button>
              </p>
            </>
          )}
          {!view && active === 'document' && (
            <>
              <DocumentTemplatesSettings />
              <SummaryModelSettings />
              <MemorySettings part="document" />
            </>
          )}
          {!view && active === 'data' && (
            <>
              <PrivacySettings part="note" />
              <StorageSettings />
              <PrivacySettings part="data" />
              <CitadelSettings />
            </>
          )}
          {!view && active === 'about' && <About checkNow={checkNow} />}
        </WholeSection>
      </div>
    </div>
  );
}
