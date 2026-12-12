'use client';

import React from 'react';
import { useSidebar } from '@/components/Sidebar/SidebarProvider';
import { contentLeft } from '@/lib/windowShape';

interface MainContentProps {
  children: React.ReactNode;
}

const MainContent: React.FC<MainContentProps> = ({ children }) => {
  const { isCollapsed } = useSidebar();

  return (
    <main
      className="content-area flex-1 min-w-0 h-screen overflow-hidden transition-[margin] duration-200"
      style={{ marginLeft: contentLeft(isCollapsed) }}
    >
      {children}
    </main>
  );
};

export default MainContent;
