'use client';

import { ReactNode, useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Lock, Pause, Video } from 'lucide-react';
import { PageHeader } from '@/components/PageHeader';
import { openMeet, participantsText, useMeetLive } from '@/lib/meet';
import { toast } from '@/lib/notice';
import { VirtualizedTranscriptView } from '@/components/VirtualizedTranscriptView';
import { useTranscripts } from '@/contexts/TranscriptContext';
import { RecordingStatus, useRecordingState } from '@/contexts/RecordingStateContext';
import { useConfig } from '@/contexts/ConfigContext';
import { LowPowerNotice } from '@/components/LowPowerNotice';
import { LevelMeter } from '@/components/audio/LevelMeter';
import { MuteButton } from '@/components/audio/MuteButton';
import { useLiveAudioLevels } from '@/hooks/useLiveAudioLevels';
import { useAudioSources, useMicMute } from '@/lib/audioSources';
import { lacks, openAccessGuide, useAccess } from '@/lib/access';
import { clockText, useRecordingClock } from '@/lib/recordingClock';
import { micHint, useRecordingMic, withoutMic } from '@/lib/recordingMic';

/** Active recording time: the core's count, running on by the real clock in
 *  between. While the recording is being finished the last time stays (the
 *  core has no count any more then and answers none); a new recording starts
 *  from 0:00 */
function useActiveSeconds(): number {
  const { isRecording, isPaused, activeDuration, status } = useRecordingState();
  const [seconds, setSeconds] = useRecordingClock(isRecording && !isPaused, isRecording ? activeDuration : null);
  const starting = status === RecordingStatus.STARTING || status === RecordingStatus.IDLE;
  useEffect(() => {
    if (isRecording && activeDuration != null) setSeconds(activeDuration);
    else if (starting) setSeconds(0);
  }, [activeDuration, isRecording, starting]); // eslint-disable-line react-hooks/exhaustive-deps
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
  const { isRecording, isPaused, status } = useRecordingState();
  const { selectedDevices } = useConfig();
  const seconds = useActiveSeconds();
  const [glossaryCount, setGlossaryCount] = useState<number | null>(null);

  useEffect(() => {
    invoke<string[]>('api_get_glossary')
      .then((terms) => setGlossaryCount(terms?.length ?? 0))
      .catch((error) => console.error('Failed to load glossary', error));
  }, []);

  const [macMic, setMacMic] = useState<{ input: string | null }>({ input: null });
  useEffect(() => {
    let gone = false;
    const look = () => {
      invoke<{ input: string | null }>('get_default_audio_devices')
        .then((found) => {
          if (!gone) setMacMic(found);
        })
        .catch(() => {});
    };
    look();
    return () => {
      gone = true;
    };
  }, [isRecording]);
  // The recording's own microphone, as it changes
  const recordingMic = useRecordingMic();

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
  // The top row's second line: starting, recording, paused or being finished
  const finishing = [RecordingStatus.STOPPING, RecordingStatus.PROCESSING_TRANSCRIPTS, RecordingStatus.SAVING].includes(status);
  const stateText =
    status === RecordingStatus.STARTING && !isRecording
      ? 'Запис починається'
      : finishing || !isRecording
      ? 'Запис завершується'
      : isPaused
      ? 'Запис на паузі'
      : 'Іде запис';
  const meet = useMeetLive();
  const [audioSources] = useAudioSources();
  const [micMuted, setMicMuted] = useMicMute();
  const levels = useLiveAudioLevels(isRecording);
  const [access] = useAccess();
  // macOS gives silence instead of the computer's sound, with no error
  const soundNotAllowed = audioSources.systemEnabled && lacks(access?.system_sound);
  const toggleMute = () => setMicMuted(!micMuted);
  // The microphone in use: the recording's own once it runs, else the chosen
  // one, else the one active in macOS
  const noMic = isRecording && withoutMic(recordingMic);
  const micName = noMic
    ? 'не записується'
    : (recordingMic?.name || selectedDevices?.micDevice || macMic.input)?.replace(/\s*\(input\)$/i, '') || 'як у macOS';
  const micTrouble = isRecording ? micHint(recordingMic) : null;
  // A source that is on but silent for this long gets a hint
  const SILENCE_HINT_S = 10;

  const sources = [
    {
      key: 'mic',
      kind: 'Мікрофон',
      label: audioSources.micEnabled ? micName : 'вимкнено',
      enabled: audioSources.micEnabled,
      level: levels.mic,
      dimmed: !audioSources.micEnabled || micMuted || noMic,
      hint: !audioSources.micEnabled
        ? null
        : micMuted
        ? 'Мікрофон вимкнено: ваш голос не записується'
        : noMic ? (
          <span className="flex flex-col items-start gap-1.5 font-semibold text-[#B3261E] dark:text-[#FF8A80]">
            {micTrouble}
            {recordingMic?.state === 'no_access' && (
              <button type="button" className="sheet-btn" onClick={openAccessGuide}>
                Надати доступ
              </button>
            )}
          </span>
        ) : micTrouble
        ? micTrouble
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
    <div className="@container flex-1 min-w-0 h-full flex flex-col">
      {/* The same top row as every page: the recording's name, its state, and
          on the right its time and buttons where the other pages have theirs */}
      <PageHeader
        title={meetingTitle || 'Новий запис'}
        subtitle={stateText}
        actions={
          <>
            <span className="rec-time ctl-36 flex-none" data-live={live} aria-label={`Час запису ${clockText(seconds)}`}>
              {isPaused
                ? <Pause className="w-2.5 h-2.5 flex-none fill-current text-[color:var(--muted-text)]" aria-hidden="true" />
                : <span className={live ? 'sidebar-rec-dot' : 'w-2.5 h-2.5 rounded-full bg-gray-400'} aria-hidden="true" />}
              {clockText(seconds)}
            </span>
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
          </>
        }
      />
      <div className="page-pad under-toolbar flex-1 min-h-0 flex flex-col">

      {/* Narrow: the live transcript keeps at least 340 pt on top, «Звук» and
          «Після запису» follow under it and the page scrolls; wide: two columns */}
      <div className="flex-1 min-h-0 grid gap-4 overflow-y-auto grid-cols-1 grid-rows-[minmax(340px,1fr)_auto] @[760px]:grid-cols-[minmax(0,1fr)_minmax(240px,300px)] @[760px]:grid-rows-[minmax(0,1fr)]">
        <section aria-label="Стенограма" className="card flex flex-col min-h-0 overflow-hidden">
          {/* The live text is a draft: after the recording, speaker recognition
              hears the whole recording again and replaces every line. One
              layout at every width: the note under the title, on one line */}
          <div className="px-7 pt-6 pb-2 min-w-0">
            <h2 className="text-[17px] font-bold text-gray-900">Стенограма наживо</h2>
            <p className="mt-0.5 truncate text-[13px] text-[color:var(--muted-text)]">Чернетка: після запису текст буде уточнено</p>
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
