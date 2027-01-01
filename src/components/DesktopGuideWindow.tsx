import { useLayoutEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { characterName } from '../characters';
import { guideLayout, type GuideFrame } from '../utils/guideLayout';
import '../styles/desktopGlass.css';
import './DesktopGuideWindow.css';

declare global {
  interface Window { __VIVIAN_GUIDE__: GuideFrame }
}

export default function DesktopGuideWindow() {
  const frame = window.__VIVIAN_GUIDE__;
  const [size, setSize] = useState([innerWidth, innerHeight]);
  useLayoutEffect(() => {
    const resize = () => setSize([innerWidth, innerHeight]);
    window.addEventListener('resize', resize);
    resize();
    void invoke('desktop_guide_ready').catch(console.warn);
    return () => window.removeEventListener('resize', resize);
  }, []);
  const g = guideLayout(frame, size[0], size[1]);
  const name = characterName(frame.character);
  return <main className="desktop-guide" role="status">
    <div className="guide-target" style={g.box} />
    <svg width="26" height="38" viewBox="0 0 26 38" aria-hidden
      style={{ left: g.x - 13, top: g.tipY - (g.above ? 38 : 0), transform: g.above ? undefined : 'rotate(180deg)' }}>
      <path d="M13 4V32M4 23L13 33L22 23" stroke="white" strokeWidth="5" />
      <path d="M13 4V32M4 23L13 33L22 23" stroke="currentColor" strokeWidth="2.5" />
    </svg>
    <aside className="vivian-glass" style={{ left: g.cardX, top: g.cardY, width: g.cardWidth, transform: g.above ? 'translateY(-100%)' : undefined }}>
      <div className="guide-copy">
        <header>
          <span className="guide-dot" aria-hidden />
          <b>{name}</b>
          <kbd>Esc</kbd>
        </header>
        <div className="guide-hint-text">{frame.hint}</div>
      </div>
    </aside>
  </main>;
}
