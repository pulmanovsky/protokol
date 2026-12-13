'use client';

import { ReactNode, useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Lock, Video } from 'lucide-react';
import { openMeet, participantsText, useMeetLive } from '@/lib/meet';
import { toast } from '@/lib/notice';
import { VirtualizedTranscriptView } from '@/components/VirtualizedTranscriptView';
import { useTranscripts } from '@/contexts/TranscriptContext';
import { useRecordingState } from '@/contexts/RecordingStateContext';
import { useConfig } from '@/contexts/ConfigContext';
import { LowPowerNotice } from '@/components/LowPowerNotice';
import { LevelMeter } from '@/components/audio/LevelMeter';
import { MuteButton } from '@/components/audio/MuteButton';
import { useLiveAudioLevels } from '@/hooks/useLiveAudioLevels';
import { useAudioSources, useMicMute } from '@/lib/audioSources';
import { lacks, openAccessGuide, useAccess } from '@/lib/access';
import { useRecordingClock } from '@/lib/recordingClock';
import { recordingService } from '@/services/recordingService';

function formatClock(totalSeconds: number): string {
  const s = Math.max(0, Math.floor(totalSeconds));
  const hh = String(Math.floor(s / 3600)).padStart(2, '0');
  const mm = String(Math.floor((s % 3600) / 60)).padStart(2, '0');
  const ss = String(s % 60).padStart(2, '0');
  return `${hh}:${mm}:${ss}`;
}

/** Active recording time: the core's count, running on by the real clock in between */
function useActiveSeconds(): number {
  const { isRecording, isPaused, activeDuration } = useRecordingState();
  const [seconds, setSeconds] = useRecordingClock(isRecording && !isPaused);
  useEffect(() => {
    setSeconds(isRecording ? activeDuration ?? 0 : 0);
  }, [activeDuration, isRecording]); // eslint-disable-line react-hooks/exhaustive-deps
  return seconds;
}

interface RecordingViewProps {
  /** Pause / finish buttons (RecordingControls, toolbar variant) */
  controls: ReactNode;
  isProcessingStop: boolean;
  isStopping: boolean;
}

export function RecordingView({ controls, isProcessingStop, isStopping }: RecordingViewProps) {
  const { transcripts, meetingTitle } = useTranscripts();
  const { isRecording, isPaused } = useRecordingState();
  const { selectedDevices } = useConfig();
  const seconds = useActiveSeconds();
  const [glossaryCount, setGlossaryCount] = useState<number | null>(null);

  useEffect(() => {
    invoke<string[]>('api_get_glossary')
      .then((terms) => setGlossaryCount(terms?.length ?? 0))
      .catch((error) => console.error('Failed to load glossary', error));
  }, []);

  const [macMic, setMacMic] = useState<{ input: string | null; recording_input: string | null }>({
    input: null,
    recording_input: null,
  });
  useEffect(() => {
    let gone = false;
    const look = () => {
      invoke<{ input: string | null; recording_input: string | null }>('get_default_audio_devices')
        .then((found) => {
          if (!gone) setMacMic(found);
        })
        .catch(() => {});
    };
    look();
    // The recording takes its microphone a moment after it starts
    const later = isRecording ? window.setTimeout(look, 3000) : undefined;
    let stop: (() => void) | undefined;
    recordingService.onMicDeviceSwitched(look).then((off) => {
      if (gone) off();
      else stop = off;
    });
    return () => {
      gone = true;
      if (later !== undefined) window.clearTimeout(later);
      stop?.();
    };
  }, [isRecording]);

  const segments = useMemo(
    () =>
      transcripts.map((t) => ({
        id: t.id,
        timestamp: t.audio_start_time ?? 0,
        endTime: t.audio_end_time,
        text: t.text,
        confidence: t.confidence,
      })),
    [transcripts],
  );

  const live = isRecording && !isPaused;
  const meet = useMeetLive();
  const [audioSources] = useAudioSources();
  const [micMuted, setMicMuted] = useMicMute();
  const levels = useLiveAudioLevels(isRecording);
  const [access] = useAccess();
  // macOS gives silence instead of the computer's sound, with no error
  const soundNotAllowed = audioSources.systemEnabled && lacks(access?.system_sound);
  const toggleMute = () => setMicMuted(!micMuted);
  // The microphone in use: the recording's own once it runs (it is taken at
  // the start), else the chosen one, else the one active in macOS
  const micName =
    (macMic.recording_input || selectedDevices?.micDevice || macMic.input)?.replace(/\s*\(input\)$/i, '') ||
    'як у macOS';
  // A source that is on but silent for this long gets a hint
  const SILENCE_HINT_S = 10;

  const sources = [
    {
      key: 'mic',
      kind: 'Мікрофон',
      label: audioSources.micEnabled ? micName : 'вимкнено',
      enabled: audioSources.micEnabled,
      level: levels.mic,
      dimmed: !audioSources.micEnabled || micMuted,
      hint: !audioSources.micEnabled
        ? null
        : micMuted
        ? 'Мікрофон вимкнено: ваш голос не записується'
        : live && levels.mic.silentFor > SILENCE_HINT_S
        ? 'Тиша з мікрофона — перевірте пристрій'
        : null,
    },
    {
      key: 'system',
      kind: 'Звук Mac',
      label: audioSources.systemEnabled ? 'весь звук Mac' : 'вимкнено',
      enabled: audioSources.systemEnabled,
      level: levels.system,
      dimmed: !audioSources.systemEnabled,
      hint: soundNotAllowed ? (
        <span className="flex flex-col items-start gap-1.5 font-semibold text-[#B3261E] dark:text-[#FF8A80]">
          Протокол не має доступу до звуку Mac: голоси учасників дзвінка не записуються
          <button type="button" className="sheet-btn" onClick={openAccessGuide}>
            Надати доступ
          </button>
        </span>
      ) : audioSources.systemEnabled && live && levels.system.silentFor > SILENCE_HINT_S ? (
        'Звуку Mac немає. Якщо співрозмовники говорять, перевірте доступ до звуку Mac'
      ) : null,
    },
  ];

  return (
    <div className="@container flex-1 min-w-0 h-full flex flex-col gap-4 p-6">
      <header data-tauri-drag-region data-notice-anchor className="glass-bar flex items-center justify-between gap-4 px-5 py-3 min-h-[64px]">
        {/* One row: the microphone button is a round icon (its text only in a very wide
            window), so the title has room; in a narrow window the title gives way */}
        <div className="flex flex-1 items-center gap-4 min-w-0">
          <span
            className={`inline-flex items-center gap-2 h-8 px-3.5 rounded-full text-sm font-bold ${
              live ? 'bg-[rgba(229,53,43,0.14)] text-[#B3261E] dark:text-[#FF8A80]' : 'bg-[var(--selected)] text-[color:var(--muted-text)]'
            }`}
          >
            <span className={`w-2.5 h-2.5 rounded-full ${live ? 'record-dot shadow-[0_0_0_4px_rgba(229,53,43,0.2)]' : 'bg-gray-400'}`} />
            {isPaused ? 'Пауза' : 'Запис'}
          </span>
          <span data-tauri-drag-region className="text-2xl font-semibold tabular-nums tracking-[-0.3px] text-gray-900">{formatClock(seconds)}</span>
          <span data-tauri-drag-region className="hidden @[680px]:inline min-w-0 text-lg font-bold text-gray-900 truncate">{meetingTitle || 'Новий запис'}</span>
        </div>
        <div className="flex flex-none items-center gap-2">
          {audioSources.micEnabled && (
            <MuteButton
              muted={micMuted}
              onToggle={toggleMute}
              disabled={!isRecording}
              withShortcut
              className="flex-none w-9 px-0 @[1000px]:w-auto @[1000px]:px-[19px]"
              labelClassName="hidden @[1000px]:inline"
            />
          )}
          {controls}
        </div>
      </header>

      {/* Narrow: the live transcript keeps at least 340 pt on top, «Звук» and
          «Після запису» follow under it and the page scrolls; wide: two columns */}
      <div className="flex-1 min-h-0 grid gap-4 overflow-y-auto grid-cols-1 grid-rows-[minmax(340px,1fr)_auto] @[760px]:grid-cols-[minmax(0,1fr)_minmax(240px,300px)] @[760px]:grid-rows-[minmax(0,1fr)]">
        <section aria-label="Стенограма" className="card flex flex-col min-h-0 overflow-hidden">
          <div className="flex items-baseline justify-between gap-3 px-7 pt-6 pb-2">
            <h2 className="text-[17px] font-bold text-gray-900">Стенограма наживо</h2>
            <span className="text-[13px] text-[color:var(--muted-text)]">дослівно, як сказано</span>
          </div>
          {/* Protokol's Google Meet window: who it sees speaking, or a way to open it
              during the recording */}
          <div className="mx-7 mt-1 mb-1 flex items-center gap-2.5 rounded-[10px] bg-[var(--system-fill)] px-3 py-2 min-w-0">
            <Video className="w-[18px] h-[18px] flex-none text-gray-900" aria-hidden="true" />
            <span className="flex-1 min-w-0 truncate text-[13px] text-gray-900">
              Google Meet
              {!meet.open ? (
                ' · вікно закрито'
              ) : meet.inCall ? (
                <>
                  {` · ${participantsText(meet.participants)}`}
                  {meet.meetMic === true && ' · мікрофон у Meet вимкнено'}
                  {meet.speaking.length > 0 && (
                    <>
                      {' · говорить: '}
                      <b>{meet.speaking.join(', ')}</b>
                    </>
                  )}
                </>
              ) : (
                ' · чекає на нараду'
              )}
            </span>
            <button
              type="button"
              onClick={() => (meet.open ? invoke('meet_show') : openMeet()).catch((e) => toast.error(`${e}`))}
              className="secondary-button flex-none ctl-28"
            >
              {meet.open ? 'Показати нараду' : 'Відкрити Google Meet'}
            </button>
          </div>
          <div className="flex-1 min-h-0 px-3 pb-3">
            <VirtualizedTranscriptView
              segments={segments}
              isRecording={isRecording}
              isPaused={isPaused}
              isProcessing={isProcessingStop}
              isStopping={isStopping}
              enableStreaming={isRecording}
              showConfidence={false}
              showStatusBar={false}
            />
          </div>
        </section>

        <aside className="flex flex-col gap-4 min-w-0">
          <section aria-label="Звук" className="card p-5 flex flex-col gap-3.5">
            <h2 className="text-[13px] font-semibold text-gray-900">Звук</h2>
            {sources.map((source) => (
              <div key={source.key} className="flex flex-col gap-1.5">
                <span
                  className={`text-[13px] truncate ${source.enabled ? 'text-gray-900' : 'text-[color:var(--muted-text)]'}`}
                  title={source.label}
                >
                  {source.kind} · {source.label}
                </span>
                <LevelMeter
                  rms={source.level.rms}
                  peakHold={source.level.peakHold}
                  dimmed={source.dimmed}
                  label={`Рівень: ${source.kind}`}
                />
                {source.hint && (
                  <span className="text-[12px] leading-[1.4] text-[color:var(--muted-text)]">{source.hint}</span>
                )}
              </div>
            ))}
          </section>

          <section aria-label="Після запису" className="card p-5 flex flex-col gap-2.5">
            <h2 className="text-[13px] font-semibold text-gray-900">Після запису</h2>
            <span className="text-[13px] text-gray-900">Формат: стенограма по доповідачах</span>
            <span className="text-[13px] text-gray-900">
              Словник: {glossaryCount == null ? '—' : `${glossaryCount} ${termsWord(glossaryCount)}`}
            </span>
            <span className="flex gap-2 items-start text-[13px] leading-[1.45] text-[color:var(--muted-text)]">
              <Lock className="w-[15px] h-[15px] flex-none mt-[1px]" aria-hidden="true" />
              Документ створюється на цьому Mac. Звук і текст нікуди не надсилаються.
            </span>
            <LowPowerNotice />
          </section>
        </aside>
      </div>
    </div>
  );
}

function termsWord(n: number): string {
  const mod10 = n % 10;
  const mod100 = n % 100;
  if (mod10 === 1 && mod100 !== 11) return 'термін';
  if (mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14)) return 'терміни';
  return 'термінів';
}
