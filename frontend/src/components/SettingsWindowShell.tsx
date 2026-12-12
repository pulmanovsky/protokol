'use client';

import { useEffect, useState } from 'react';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { ThemeProvider, themeBootScript } from '@/contexts/ThemeContext';
import { RecordingStateProvider } from '@/contexts/RecordingStateContext';
import { ConfigProvider } from '@/contexts/ConfigContext';
import { OllamaDownloadProvider } from '@/contexts/OllamaDownloadContext';
import { SidebarProvider } from '@/components/Sidebar/SidebarProvider';
import { TooltipProvider } from '@/components/ui/tooltip';
import { NoticeHost } from '@/lib/notice';
import { DownloadProgressToastProvider } from '@/components/shared/DownloadProgressToast';
import { FeedbackDialog } from '@/components/FeedbackDialog';
import { WhatsNew } from '@/components/WhatsNew';
import { WindowErrors } from '@/components/JournalBridge';
import { reportDrop } from '@/lib/reportImages';
import { inSettingsWindow, openSettings } from '@/lib/settingsWindow';
import { followTextSize } from '@/lib/uiPrefs';

/** Pictures dropped on this window go to an open report form, nowhere else */
function ReportDrop() {
  useEffect(() => {
    let un: (() => void) | undefined;
    let alive = true;
    getCurrentWebview()
      .onDragDropEvent((e) => {
        if (e.payload.type === 'drop') reportDrop.take?.(e.payload.paths);
      })
      .then((f) => {
        if (alive) un = f;
        else f();
      })
      .catch(() => {});
    return () => {
      alive = false;
      un?.();
    };
  }, []);
  return null;
}

/**
 * The «Налаштування» window (src-tauri/src/settings_window.rs): the settings
 * page with the state it needs and none of the main window around it. If the
 * main window lands on /settings (an old link), the settings window opens
 * instead and the main window goes home.
 */
export function SettingsWindowShell({ children }: { children: React.ReactNode }) {
  const [here, setHere] = useState<boolean | null>(null);

  useEffect(() => {
    const mine = inSettingsWindow() || !(window as unknown as { __TAURI_INTERNALS__?: { metadata?: unknown } }).__TAURI_INTERNALS__?.metadata;
    if (!mine) {
      openSettings(window.location.search.replace(/^\?/, ''));
      window.location.replace('/');
    }
    setHere(mine);
  }, []);
  // ⌘+ / ⌘− pressed in the main window: the «Розмір тексту» switch here follows
  useEffect(() => followTextSize(), []);

  return (
    <html lang="uk" suppressHydrationWarning>
      <head>
        <script dangerouslySetInnerHTML={{ __html: themeBootScript }} />
      </head>
      <body className="settings-window font-sans antialiased">
        <WindowErrors name="settings" />
        {here !== false && (
          <ThemeProvider>
            <RecordingStateProvider quiet>
              <ConfigProvider>
                <OllamaDownloadProvider>
                  <SidebarProvider>
                    <TooltipProvider>
                      <DownloadProgressToastProvider />
                      <NoticeHost left={0} />
                      <FeedbackDialog />
                      <WhatsNew byItself={false} />
                      <ReportDrop />
                      {children}
                    </TooltipProvider>
                  </SidebarProvider>
                </OllamaDownloadProvider>
              </ConfigProvider>
            </RecordingStateProvider>
          </ThemeProvider>
        )}
      </body>
    </html>
  );
}
