'use client';

import { useEffect, useState } from 'react';
import { PageHeader } from '@/components/PageHeader';
import { GlossarySettings } from '@/components/GlossarySettings';
import { GlossarySuggestions } from '@/components/GlossarySuggestions';
import { GlossaryLearned } from '@/components/GlossaryLearned';
import { LearnedCorrections } from '@/components/LearnedCorrections';
import { LearnedOverview } from '@/components/LearnedOverview';
import { MemoryPanel } from '@/components/MemoryPanel';
import { useCallback } from 'react';

export default function GlossaryPage() {
  // Re-read the glossary after a suggestion is accepted
  const [version, setVersion] = useState(0);
  const bump = useCallback(() => setVersion((v) => v + 1), []);
  // «Пам'ять» first; ?tab=words opens the words (a link from the transcript may ask for either)
  const [tab, setTab] = useState<'memory' | 'words'>('memory');
  useEffect(() => {
    try {
      if (new URLSearchParams(window.location.search).get('tab') === 'words') setTab('words');
    } catch {
      // the default tab
    }
  }, []);
  return (
    <div className="@container h-full min-w-0 flex flex-col">
      <PageHeader
        title="Словник"
        subtitle={tab === 'memory' ? 'Що програма бере з ваших виправлень' : 'Як правильно писати імена, посади та абревіатури'}
      />
      <div className="flex-1 min-h-0 overflow-y-auto custom-scrollbar">
      <div className="page-pad under-toolbar flex flex-col gap-6">
        {/* The two parts of the dictionary, under the top row on the right (as
            the filter on «Записи»): the top row is the same on every page */}
        <div className="flex items-center justify-end">
          <div className="step-switch flex-none" role="tablist" aria-label="Розділ словника">
            <button type="button" role="tab" aria-selected={tab === 'memory'} data-on={tab === 'memory'} onClick={() => setTab('memory')}>
              Пам&apos;ять
            </button>
            <button type="button" role="tab" aria-selected={tab === 'words'} data-on={tab === 'words'} onClick={() => setTab('words')}>
              Слова
            </button>
          </div>
        </div>
        {tab === 'memory' ? (
          <MemoryPanel version={version} onChanged={bump} />
        ) : (
          <>
            <GlossarySuggestions onChanged={bump} />
            <LearnedOverview version={version} />
            <LearnedCorrections version={version} />
            <GlossaryLearned version={version} onChanged={bump} />
            <GlossarySettings key={version} />
          </>
        )}
      </div>
      </div>
    </div>
  );
}
