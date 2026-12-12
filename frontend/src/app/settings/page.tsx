'use client';

import React, { useState, useEffect, Suspense } from 'react';
import { Settings2, Bell, Brain, HardDrive, Shield, Mic, AudioLines, FileText, CalendarDays, Palette, Video, Info as InfoIcon, ChevronLeft } from 'lucide-react';
import { invoke, whenSettled } from '@/lib/settingsInvoke';
import { useRouter, useSearchParams } from 'next/navigation';
import { TranscriptSettings } from '@/components/TranscriptSettings';
import { RecordingSettings } from '@/components/RecordingSettings';
import { GeneralSettings } from '@/components/settings/GeneralSettings';
import { StorageSettings } from '@/components/settings/StorageSettings';
import { MemorySettings } from '@/components/settings/MemorySettings';
import { PrivacySettings } from '@/components/settings/PrivacySettings';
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

// Sections in the order of the left list (macOS System Settings layout)
const SECTIONS = [
  { value: 'general', label: 'Загальні', icon: Settings2 },
  { value: 'notifications', label: 'Сповіщення', icon: Bell },
  { value: 'recording', label: 'Запис', icon: Mic },
  { value: 'meet', label: 'Google Meet', icon: Video },
  { value: 'transcription', label: 'Стенограма', icon: AudioLines },
  { value: 'memory', label: "Пам'ять", icon: Brain },
  { value: 'document', label: 'Документ', icon: FileText },
  { value: 'calendar', label: 'Календар', icon: CalendarDays },
  { value: 'appearance', label: 'Вигляд', icon: Palette },
  { value: 'storage', label: 'Сховище', icon: HardDrive },
  { value: 'privacy', label: 'Конфіденційність', icon: Shield },
  { value: 'about', label: 'Про програму', icon: InfoIcon },
] as const;

type SectionValue = (typeof SECTIONS)[number]['value'];

// Older links used ?tab=<name>
const LEGACY_TABS: Record<string, SectionValue> = {
  general: 'general',
  recording: 'recording',
  Transcriptionmodels: 'transcription',
  summaryModels: 'document',
  calendar: 'calendar',
  beta: 'general',
  about: 'about',
};

// Pages inside a section (?view=…), with «‹ section» above their title
const VIEWS: Record<string, { section: SectionValue; title: string }> = {
  history: { section: 'memory', title: 'Історія донавчання' },
  quality: { section: 'memory', title: 'Якість розпізнавання' },
};

// Sections merged in 0.3.11 (links from older screens still work)
const MERGED_SECTIONS: Record<string, SectionValue> = {
  protocol: 'document',
  types: 'document',
};

/** Longest a section stays hidden while its data comes in; slower values then fill their rows */
const REVEAL_MAX_MS = 500;

/**
 * A section appears whole: hidden until the data its parts asked for on
 * opening is in and drawn (usually a few tens of ms), not part now and the
 * rest a moment later. The effect runs after its children's, so their first
 * calls are already under way.
 */
function WholeSection({ children }: { children: React.ReactNode }) {
  const [shown, setShown] = useState(false);
  useEffect(() => whenSettled(() => setShown(true), REVEAL_MAX_MS), []);
  return (
    <div className={`settings-pane max-w-[680px] flex flex-col gap-5 pb-8 pr-2 ${shown ? '' : 'invisible'}`} aria-busy={!shown}>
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
  const tab = searchParams.get('tab');
  const viewName = searchParams.get('view');
  const section = searchParams.get('section');
  const requested = (section && MERGED_SECTIONS[section]) || section || (tab ? LEGACY_TABS[tab] : null);
  // «Протокол → Перевірити оновлення…» opens «Про програму» with ?check=1
  const checkNow = searchParams.get('check') === '1';
  const { transcriptModelConfig, setTranscriptModelConfig } = useConfig();
  const [active, setActive] = useState<SectionValue>('general');

  useEffect(() => {
    if (requested && SECTIONS.some((s) => s.value === requested)) {
      setActive(requested as SectionValue);
    }
  }, [requested]);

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

  return (
    // Below 720 px of width the list of sections becomes a pop-up menu above
    // the section, which then gets the whole width
    <div className="@container h-full min-h-0 flex flex-col">
      <header data-tauri-drag-region data-notice-anchor className="flex-none px-6 @[720px]:px-8 pt-8 pb-5 flex flex-wrap items-center justify-between gap-x-4 gap-y-3">
        <h1 data-tauri-drag-region className="text-[30px] font-bold tracking-[-0.6px] text-gray-900">Налаштування</h1>
        <label className="@[720px]:hidden flex items-center gap-2 text-[13px] text-[color:var(--muted-text)]">
          Розділ
          <select
            className="h-8 px-2.5 text-[13.5px] text-gray-900"
            value={active}
            onChange={(e) => {
              const value = e.target.value as typeof active;
              if (viewName) router.replace(`/settings?section=${value}`);
              setActive(value);
            }}
          >
            {SECTIONS.map(({ value, label }) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </select>
        </label>
      </header>

      <div className="flex-1 min-h-0 flex gap-6 px-6 @[720px]:px-8 pb-8">
        <nav aria-label="Розділи налаштувань" className="hidden @[720px]:flex w-[220px] flex-none flex-col gap-0.5">
          {SECTIONS.map(({ value, label, icon: Icon }) => (
            <React.Fragment key={value}>
            {(value === 'recording' || value === 'appearance' || value === 'about') && <div className="h-px bg-[var(--hairline)] mx-2.5 my-2" aria-hidden="true" />}
            <button
              type="button"
              data-active={active === value}
              aria-current={active === value ? 'page' : undefined}
              onClick={() => {
                if (viewName) router.replace(`/settings?section=${value}`);
                setActive(value);
              }}
              className="nav-row h-8 px-2.5 gap-2.5 text-sm"
            >
              <Icon className="w-4 h-4 flex-shrink-0" />
              <span className="truncate">{label}</span>
            </button>
            </React.Fragment>
          ))}
        </nav>

        {/* The only scroll container on this screen */}
        <div className="flex-1 min-w-0 overflow-y-auto overflow-x-hidden custom-scrollbar" key={`${active}-${view?.title ?? ''}`}>
          <WholeSection>
            {view ? (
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
            ) : (
              <h2 className="settings-title">{current.label}</h2>
            )}
            {!view && active === 'general' && <GeneralSettings />}
            {!view && active === 'notifications' && <NotificationsSettings />}
            {!view && active === 'recording' && <RecordingSettings />}
            {!view && active === 'meet' && <MeetSettings />}
            {!view && active === 'transcription' && (
              <>
                <TranscriptSettings
                  transcriptModelConfig={transcriptModelConfig}
                  setTranscriptModelConfig={setTranscriptModelConfig}
                />
                <SettingsGroup title="Перегляд і прослуховування">
                  <WordHighlightRow />
                  <ClickWordRow />
                </SettingsGroup>
              </>
            )}
            {!view && active === 'document' && (
              <>
                <DocumentTemplatesSettings />
                <SummaryModelSettings />
              </>
            )}
            {!view && active === 'memory' && <MemorySettings />}
            {!view && active === 'calendar' && <CalendarSettings />}
            {!view && active === 'appearance' && <AppearanceSettings />}
            {!view && active === 'storage' && <StorageSettings />}
            {!view && active === 'privacy' && <PrivacySettings />}
            {!view && active === 'about' && <About checkNow={checkNow} />}
          </WholeSection>
        </div>
      </div>
    </div>
  );
}
