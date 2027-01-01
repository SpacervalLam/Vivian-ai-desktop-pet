import { createPortal } from 'react-dom';
import { memo, useCallback, useId, useLayoutEffect, useReducer, useRef } from 'react';
import type { SnowShelf, Snowball } from './composerSnowPhysics';
import './ComposerSnow.css';

export function Snowfall({ local }: { local: boolean }) {
  return <div className={`composer-snowfall${local ? ' is-local' : ''}`} aria-hidden="true" />;
}

// Stable contours and grain keep each packed ball recognizable while rolling.
const PackedSnow = memo(function PackedSnow({ seed, r }: { seed: number; r: number }) {
  const points = Array.from({ length: 32 }, (_, i) => {
    const a = i * Math.PI / 16;
    const radius = 10 + .45 * Math.sin(3*a + seed) + .35 * Math.cos(5*a - seed) + .28 * Math.sin(13*a + seed);
    return [radius * Math.cos(a), radius * Math.sin(a) * .97];
  });
  const path = points.map(([x,y], i) => {
    const next = points[(i+1)%points.length];
    return `Q${x} ${y} ${(x+next[0])/2} ${(y+next[1])/2}`;
  }).join(' ');
  return <g transform={`scale(${r/10})`}>
    <path d={`M${(points[31][0]+points[0][0])/2} ${points[31][1]/2} ${path}Z`} strokeWidth=".55"/>
    <g stroke="none">
      {points.map(([x,y],i) => {
        const t = .15 + .74 * Math.abs(Math.sin(seed + 17*i));
        return <ellipse key={i} cx={x*t} cy={y*t} rx={.25 + t*.36} ry=".35"
          fill={i%3 ? '#8ca8c0' : '#fff'} opacity={i%3 ? .24 : .92}/>;
      })}
    </g>
  </g>;
});

function Ball({ ball, fill }: { ball: Snowball; fill: string }) {
  const { x, y, r, head } = ball;
  const assembled = useRef(!!head);
  if (!head) assembled.current = false;
  return (
    <g data-ball={ball.id} transform={`translate(${x} ${-y})`} fill={fill}>
      <circle r={Math.max(r, 9)} fill="transparent" stroke="none" />
      <g transform={`rotate(${ball.angle ?? 0})`}><PackedSnow seed={ball.id} r={r} /></g>
      {!!head && (
        <g className={`composer-snowman${assembled.current ? '' : ' is-new'}`}>
          <g transform={`scale(${r / 10})`} strokeLinecap="round">
            <path d="M-8 -2l-4 -1 -3 -4m3 4 -1 -4 M8 -2l4 -4 3 -1m-3 1 1 -4" fill="none" stroke="#896951" strokeWidth="1.3" />
            <path d="M-5 -6 Q-6 -1 -10 2" fill="none" stroke="#c44a39" strokeWidth="3" />
            <path d="M-6 -8 Q1 -5 6 -8" fill="none" stroke="#e3654c" strokeWidth="3.2" />
            <circle cy="-1" r="1.1" fill="#514239" />
            <circle cy="3.5" r="1.1" fill="#514239" />
          </g>
          <g transform={`translate(${r*.05} ${-0.86 * r - head}) rotate(-6) scale(${head / 8})`}>
            <PackedSnow seed={ball.headId ?? ball.id} r={8} />
            <g stroke="none">
              <circle cx="-2.5" cy="-1" r="1.12" fill="#393338" />
              <circle cx="3.7" cy="-1" r="1.12" fill="#393338" />
              <ellipse cx="-4.6" cy="1.6" rx="1.6" ry="1" fill="#ffb6a8" />
              <path d="M0 0 Q-1 1 0 2.4 L7 1Z" fill="#f58b2e" />
            </g>
          </g>
        </g>
      )}
    </g>
  );
}

// The shelf occupies no layout height. Only the snow itself accepts pointer events.
const baseline = 594;
export const ComposerSnow = memo(function ComposerSnow({ shelf, dock = false }: { shelf: SnowShelf; dock?: boolean }) {
  const [, paint] = useReducer(n => n + 1, 0);
  const svg = useRef<SVGSVGElement>(null);
  const gradient = useId();
  const frame = useRef(0);
  const refill = useRef<number>();

  const sync = useCallback(() => {
    const rect = svg.current!.getBoundingClientRect();
    shelf.viewport(rect.left + 12, rect.top + baseline, window.innerWidth, window.innerHeight);
  }, [shelf]);

  const resume = useCallback(() => {
    if (!frame.current && shelf.inFlight) {
      let last = performance.now();
      const tick = (now: number) => {
        sync();
        const moving = shelf.step(Math.min(0.032, Math.max(0, now - last) / 1000));
        last = now;
        paint();
        frame.current = moving ? requestAnimationFrame(tick) : 0;
      };
      frame.current = requestAnimationFrame(tick);
    }
    window.clearInterval(refill.current);
    if (shelf.needsSnow) {
      refill.current = window.setInterval(() => {
        if (shelf.replenish()) paint();
        else window.clearInterval(refill.current);
      }, 300);
    }
  }, [shelf, sync]);

  useLayoutEffect(() => {
    const compact = window.matchMedia('(max-height: 540px)');
    const resize = () => {
      sync();
      shelf.resize(svg.current!.clientWidth - 24, compact.matches ? 8 : 16);
      paint();
    };
    resize();
    resume();
    const observer = new ResizeObserver(resize);
    observer.observe(svg.current!);
    window.addEventListener('resize', resize);
    compact.addEventListener('change', resize);
    return () => {
      observer.disconnect();
      window.removeEventListener('resize', resize);
      compact.removeEventListener('change', resize);
      if (shelf.drag) shelf.release(shelf.drag.pointer, performance.now(), false);
      cancelAnimationFrame(frame.current);
      frame.current = 0;
      window.clearInterval(refill.current);
    };
  }, [shelf, resume, sync]);

  function point(e: React.PointerEvent<HTMLDivElement>) {
    sync();
    const rect = svg.current!.getBoundingClientRect();
    return { x: e.clientX - rect.left - 12, y: rect.top + baseline - e.clientY };
  }

  function drop(e: React.PointerEvent<HTMLDivElement>) {
    if (shelf.drag?.pointer !== e.pointerId) return;
    const animate = e.type === 'pointerup' && !window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    shelf.release(e.pointerId, e.timeStamp, animate);
    paint();
    resume();
  }

  return (
    <div className={`composer-snow${dock ? ' on-dock' : ''}`} aria-hidden="true"
        onPointerDown={e => {
          if (e.button !== 0 || shelf.drag) return;
          e.preventDefault();
          const { x, y } = point(e);
          const id = (e.target as Element).closest('[data-ball]')?.getAttribute('data-ball');
          shelf.grab(e.pointerId, x, y, e.timeStamp, Number(id));
          e.currentTarget.setPointerCapture(e.pointerId);
          window.clearInterval(refill.current);
          paint();
        }}
        onPointerMove={e => {
          if (shelf.drag?.pointer !== e.pointerId) return;
          const { x, y } = point(e);
          shelf.move(e.pointerId, x, y, e.timeStamp);
          paint();
        }}
        onPointerUp={drop} onPointerCancel={drop} onLostPointerCapture={drop}>
      <svg ref={svg} height="600" width="100%">
        <defs>
          <radialGradient id={gradient} cx="35%" cy="25%" r="78%">
            <stop stopColor="white" />
            <stop offset=".68" stopColor="#eaf3fb" />
            <stop offset="1" stopColor="#bcd2e6" />
          </radialGradient>
        </defs>
        <g transform={`translate(12 ${baseline})`}>
          <rect y="-15" width={shelf.width} height="18" fill="transparent" stroke="none" />
          {!!shelf.width && <path className="composer-snow-bank" d={shelf.path} />}
          {shelf.balls.filter(b => !shelf.moving(b)).map(ball => <Ball key={ball.id} ball={ball} fill={`url(#${gradient})`} />)}
        </g>
      </svg>
      {createPortal(
        <svg className="composer-snow-window" aria-hidden="true">
          {shelf.balls.filter(b => shelf.moving(b)).map(ball =>
            <g key={ball.id} transform={`translate(${-shelf.left} ${shelf.top})`}>
              <Ball ball={ball} fill={`url(#${gradient})`} />
            </g>)}
          {shelf.fragments.map((p,i) => <circle key={i} cx={p.x-shelf.left} cy={shelf.top-p.y}
            r={.7 + i%3*.45} fill="#ecf7ff" opacity={Math.min(1,p.life*6)}/>)}
        </svg>, document.body)}
    </div>
  );
});
