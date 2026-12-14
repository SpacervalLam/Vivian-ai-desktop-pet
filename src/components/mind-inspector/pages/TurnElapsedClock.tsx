import React, { useEffect, useState } from 'react';

export function formatElapsedClock(ms: number): string {
  const sec = Math.max(0, Math.floor(ms / 1000));
  const m = Math.floor(sec / 60);
  return m > 0 ? `${m}m${String(sec % 60).padStart(2, '0')}s` : `${sec}s`;
}

interface TurnElapsedClockProps {
  startMs: number | null;
  minMs?: number;
  className?: string;
  style?: React.CSSProperties;
}

/**
 * Isolated 1-second timer leaf component so ticking elapsed time
 * never triggers re-renders of the parent CodeAgentPageNew tree.
 */
export const TurnElapsedClock: React.FC<TurnElapsedClockProps> = React.memo(({
  startMs,
  minMs = 0,
  className,
  style,
}) => {
  const [elapsed, setElapsed] = useState(() => (startMs === null ? 0 : Math.max(0, Date.now() - startMs)));

  useEffect(() => {
    if (startMs === null) {
      setElapsed(0);
      return;
    }
    const update = () => {
      if (document.visibilityState === 'visible') {
        setElapsed(Math.max(0, Date.now() - startMs));
      }
    };
    setElapsed(Math.max(0, Date.now() - startMs));
    const timer = window.setInterval(update, 1000);
    document.addEventListener('visibilitychange', update);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener('visibilitychange', update);
    };
  }, [startMs]);

  if (startMs === null || elapsed < minMs) return null;
  return (
    <span className={className} style={style}>
      {formatElapsedClock(elapsed)}
    </span>
  );
});
