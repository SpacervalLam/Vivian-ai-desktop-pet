import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { useTranslation } from 'react-i18next';
import { ChevronDown, Mic, MicOff, Phone, Volume2, VolumeX } from 'lucide-react';
import { AiAvatar } from './chat/ChatAvatars';
import RealtimeWorkPanel from './RealtimeWorkPanel';
import RealtimeScreenPanel from './RealtimeScreenPanel';
import { characterName } from '../characters';

type CallState = 'idle' | 'connecting' | 'active' | 'closing' | 'error';

interface AudioStatus {
  moss?: boolean;
  character_id: string;
  call_id: string;
  state: CallState;
  muted: boolean;
  speaker_on: boolean;
}

interface RealtimeEvent {
  character_id: string;
  type: string;
  state?: CallState;
  dialog_id?: string;
  text?: string;
  seconds?: number;
  message?: string;
  input_text_tokens?: number;
  input_audio_tokens?: number;
  output_text_tokens?: number;
  output_audio_tokens?: number;
}

function formatDuration(seconds: number): string {
  const m = Math.floor(seconds / 60);
  const s = seconds % 60;
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

interface RealtimeCallOverlayProps {
  characterId: string;
  minimized: boolean;
  onClose: () => void;
  onMinimize: () => void;
  onExpand: () => void;
}

export default function RealtimeCallOverlay({ characterId, minimized, onClose, onMinimize, onExpand }: RealtimeCallOverlayProps) {
  const { t } = useTranslation();
  const [state, setState] = useState<CallState>('connecting');
  const [duration, setDuration] = useState(0);
  const [asrText, setAsrText] = useState('');
  const [aiText, setAiText] = useState('');
  const [errorMessage, setErrorMessage] = useState('');
  const [audio, setAudio] = useState<AudioStatus | null>(null);
  const [screenOpen, setScreenOpen] = useState(false);
  useEffect(() => { setScreenOpen(false); }, [minimized, audio?.call_id]);
  const [audioBusy, setAudioBusy] = useState(false);
  const [audioError, setAudioError] = useState('');
  const muted = audio?.muted ?? false;
  const speakerOn = audio?.speaker_on ?? true;
  const [aiSpeaking, setAiSpeaking] = useState(false);
  const [usage, setUsage] = useState<{ in: number; out: number } | null>(null);
  const stoppedRef = useRef(false);
  const wasActiveRef = useRef(false);
  const failedRef = useRef(false);
  const [avatarMissing, setAvatarMissing] = useState(false);
  const callbacks = useRef({ onClose, t });
  callbacks.current = { onClose, t };

  useEffect(() => {
    let cancelled = false;
    let unlisten: UnlistenFn | undefined;
    void (async () => {
      const fn = await listen<RealtimeEvent>('realtime:event', (e) => {
        const ev = e.payload;
        if (cancelled || stoppedRef.current || ev.character_id !== characterId) return;
        switch (ev.type) {
          case 'state_changed':
            if (ev.state) {
              if (ev.state !== 'idle' || !failedRef.current) setState(ev.state);
              if (ev.state === 'active') wasActiveRef.current = true;
              if (ev.state === 'idle') {
                setAiSpeaking(false);
                if (wasActiveRef.current && !stoppedRef.current && !failedRef.current) {
                  stoppedRef.current = true;
                  callbacks.current.onClose();
                }
              }
              if (ev.state === 'error') setAiSpeaking(false);
            }
            break;
          case 'asr_partial':
          case 'asr_final':
            if (ev.text) setAsrText(ev.text);
            break;
          case 'ai_text_started':
            setAiText('');
            break;
          case 'ai_text_delta':
            if (ev.text) setAiText((prev) => prev + ev.text);
            break;
          case 'ai_text_done':
            if (ev.text) setAiText(ev.text);
            break;
          case 'ai_audio_started':
            setAiSpeaking(true);
            break;
          case 'ai_audio_finished':
            setAiSpeaking(false);
            break;
          case 'duration_tick':
            if (typeof ev.seconds === 'number') setDuration(ev.seconds);
            break;
          case 'usage':
            setUsage({
              in: (ev.input_text_tokens ?? 0) + (ev.input_audio_tokens ?? 0),
              out: (ev.output_text_tokens ?? 0) + (ev.output_audio_tokens ?? 0),
            });
            break;
          case 'error':
            failedRef.current = true;
            setErrorMessage(ev.message ?? callbacks.current.t('realtime.status_error'));
            setState('error');
            break;
        }
      });

      // 卸载竞态：cleanup 先于 listen resolve 执行时，必须当场解绑，
      // 否则监听器（含闭包引用链）永久残留
      if (cancelled || stoppedRef.current) {
        fn();
        return;
      }
      unlisten = fn;
      const status = await invoke<AudioStatus>('get_realtime_status', { characterId });
      if (cancelled || stoppedRef.current) return;
      if (status.state === 'active') wasActiveRef.current = true;
      if (status.state !== 'idle') {
        setState(status.state);
      } else {
        setState('connecting');
        await invoke('start_realtime_call', { characterId });
      }
    })().catch((err) => {
      if (cancelled || stoppedRef.current) return;
      failedRef.current = true;
      setErrorMessage(String(err));
      setState('error');
    });

    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [characterId]);

  const handleHangup = useCallback(async () => {
    if (stoppedRef.current) return;
    stoppedRef.current = true;
    setState('closing');
    try {
      await invoke('stop_realtime_call', { characterId });
    } catch (err) {
      stoppedRef.current = false;
      failedRef.current = true;
      setErrorMessage(String(err));
      setState('error');
      return;
    }
    onClose();
  }, [characterId, onClose]);

  const handleRetry = useCallback(async () => {
    setErrorMessage('');
    setAiText('');
    setAsrText('');
    setDuration(0);
    setUsage(null);
    wasActiveRef.current = false;
    setState('connecting');
    try {
      await invoke('stop_realtime_call', { characterId });
      if (stoppedRef.current) return;
      failedRef.current = false;
      await invoke('start_realtime_call', { characterId });
    } catch (err) {
      if (stoppedRef.current) return;
      failedRef.current = true;
      setErrorMessage(String(err));
      setState('error');
    }
  }, [characterId]);

  // Restore native routing when attaching to an active call.
  useEffect(() => {
    setAudio(null);
    setAudioError('');
    if (state !== 'active') return;
    let disposed = false;
    void invoke<AudioStatus>('get_realtime_status', { characterId })
      .then((status) => {
        if (!disposed && status.character_id === characterId && status.state === 'active' && status.call_id) {
          setAudio(status);
        }
      })
      .catch((err) => { if (!disposed) setAudioError(String(err)); });
    return () => { disposed = true; };
  }, [state, characterId]);

  async function updateAudio(change: { muted?: boolean; speakerOn?: boolean }) {
    if (!audio || audioBusy || state !== 'active') return;
    setAudioBusy(true);
    setAudioError('');
    try {
      const next = await invoke<AudioStatus>('set_realtime_audio', {
        characterId: audio.character_id, callId: audio.call_id, ...change,
      });
      setAudio((prev) => prev && next.call_id === prev.call_id && next.character_id === prev.character_id ? next : prev);
    } catch (err) {
      setAudioError(String(err));
    } finally {
      setAudioBusy(false);
    }
  }

  const isActive = state === 'active';
  const isConnecting = state === 'connecting';
  const isError = state === 'error';

  const statusText = (() => {
    switch (state) {
      case 'idle': return t('realtime.status_idle');
      case 'connecting': return t('realtime.status_connecting');
      case 'active': return muted ? t('realtime.muted') : aiSpeaking ? t('realtime.ai_speaking') : t('realtime.listening');
      case 'closing': return t('realtime.status_closing');
      case 'error': return t('realtime.status_error');
    }
  })();

  return (
    <>
    {minimized && <RealtimeCallBubble characterId={characterId} state={state} duration={duration}
      muted={muted} aiSpeaking={aiSpeaking} onExpand={onExpand} />}
    <div
      role="dialog" aria-modal="true" aria-label={t('realtime.contact_name')}
      style={{
        position: 'absolute',
        inset: 0,
        zIndex: 500,
        display: minimized ? 'none' : 'flex',
        flexDirection: 'column',
        alignItems: 'center',
        justifyContent: 'space-between',
        padding: '52px 28px 40px',
        background: 'radial-gradient(ellipse at 15% 4%, #a0b9e340, transparent 62%), linear-gradient(154deg, #263349df, #1a2133f5 60%, #384052eb)',
        backdropFilter: 'blur(36px) saturate(120%)',
        color: '#fff',
        userSelect: 'none',
        overflow: 'hidden',
        borderRadius: 'inherit',
      }}
    >
      {/* 顶部导航栏：返回 + 名称/状态 */}
      <div style={{ width: '100%', display: 'flex', alignItems: 'center', justifyContent: 'space-between', position: 'relative' }}>
        <button
          autoFocus
          onClick={onMinimize}
          title={t('realtime.minimize')}
          style={{
            width: 36, height: 36,
            borderRadius: '50%',
            border: 'none',
            background: 'rgba(255,255,255,0.1)',
            display: 'flex', alignItems: 'center', justifyContent: 'center',
            cursor: 'pointer',
            transition: 'background 0.15s',
          }}
          onMouseEnter={(e) => (e.currentTarget.style.background = 'rgba(255,255,255,0.2)')}
          onMouseLeave={(e) => (e.currentTarget.style.background = 'rgba(255,255,255,0.1)')}
        >
          <ChevronDown size={20} color="white" />
        </button>
        <div style={{ textAlign: 'center', position: 'absolute', left: '50%', transform: 'translateX(-50%)' }}>
          <div style={{ fontSize: 17, fontWeight: 600, letterSpacing: 0.3 }}>
            {characterName(characterId) || t('realtime.contact_name')}
          </div>
          <div style={{ fontSize: 12, color: 'rgba(255,255,255,0.5)', marginTop: 2, height: 16 }}>
            {isConnecting || isError ? statusText : [formatDuration(duration), muted && t('realtime.muted')].filter(Boolean).join(' · ')}
          </div>
        </div>
        <div style={{ width: 36 }} />
      </div>

      {/* 中部：头像 + 声波 + 字幕 */}
      <div style={{ display: 'flex', flexDirection: 'column', alignItems: 'center', gap: 14, flex: 1, minHeight: 0, overflowY: 'auto', justifyContent: 'safe center', width: '100%', paddingBlock: 12 }}>
        <div hidden={screenOpen} style={{ position: 'relative', flexShrink: 0 }}>
          <div
            onErrorCapture={() => setAvatarMissing(true)}
            onLoadCapture={() => setAvatarMissing(false)}
            style={{
              width: 120,
              height: 120,
              display: 'grid',
              placeItems: 'center',
              background: 'linear-gradient(145deg, #b3d7f9b3, #788bbf88 55%, #e5edff6b)',
              border: '1px solid #ffffff50',
              borderRadius: '50%',
              overflow: 'hidden',
              boxShadow: aiSpeaking
                ? '0 0 50px rgba(102, 126, 234, 0.5), 0 0 100px rgba(118, 75, 162, 0.2)'
                : '0 8px 32px rgba(0,0,0,0.4)',
              transition: 'box-shadow 0.4s',
              animation: aiSpeaking ? 'realtime-pulse 1.5s ease-in-out infinite' : 'none',
            }}
          >
            {avatarMissing && <span style={{ fontSize: 48, fontWeight: 500 }}>
              {Array.from(characterName(characterId) || characterId)[0]?.toUpperCase()}
            </span>}
            <div hidden={avatarMissing}><AiAvatar size={120} characterId={characterId} /></div>
          </div>
          {isActive && (
            <div
              style={{
                position: 'absolute',
                bottom: -2,
                right: -2,
                width: 28,
                height: 28,
                borderRadius: '50%',
                background: '#34C759',
                border: '3px solid #1C1C1E',
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <svg width="12" height="12" viewBox="0 0 24 24" fill="none">
                <path d="M5 12l5 5L20 7" stroke="#fff" strokeWidth="2.5" strokeLinecap="round" strokeLinejoin="round" />
              </svg>
            </div>
          )}
        </div>

        {/* 声波条 */}
        <div style={{ display: 'flex', gap: 4, alignItems: 'center', height: 36 }}>
          {Array.from({ length: 9 }).map((_, i) => (
            // 静态条，用 index 作 key
            <div
              key={i}
              style={{
                width: 3,
                borderRadius: 2,
                background: isActive
                  ? (aiSpeaking ? '#667eea' : 'rgba(255,255,255,0.3)')
                  : 'rgba(255,255,255,0.15)',
                animation: (isActive && aiSpeaking) ? `realtime-wave 0.9s ease-in-out ${i * 0.08}s infinite alternate` : 'none',
                height: aiSpeaking ? undefined : (isConnecting ? 4 : 6),
                transition: 'height 0.3s',
              }}
            />
          ))}
        </div>

        {/* 实时字幕 */}
        <div
          style={{
            minHeight: 38,
            maxHeight: 112,
            flexShrink: 0,
            overflowY: 'auto',
            overflowWrap: 'anywhere',
            maxWidth: 320,
            textAlign: 'center',
            fontSize: 14,
            lineHeight: 1.6,
            color: 'rgba(255,255,255,0.8)',
          }}
        >
          {asrText && (
            <div style={{ marginBottom: 8, color: 'rgba(255,255,255,0.84)' }}>
              <span style={{ marginRight: 6, color: 'rgba(255,255,255,0.3)' }}>{t('realtime.you')}:</span>
              {asrText}
            </div>
          )}
          {aiText && (
            <div>
              <span style={{ marginRight: 6, color: 'rgba(255,255,255,0.3)' }}>{characterName(characterId) || t('realtime.contact_name')}:</span>
              {aiText}
            </div>
          )}
          {!asrText && !aiText && isActive && (
            <div style={{ color: 'rgba(255,255,255,0.3)', fontSize: 13 }}>{statusText}</div>
          )}
        </div>

        {isActive && audio?.moss && !minimized && (
          <RealtimeScreenPanel key={audio.call_id} characterId={audio.character_id} callId={audio.call_id} onExpand={setScreenOpen} />
        )}
        {isActive && audio && !screenOpen && (
          <RealtimeWorkPanel key={audio.call_id} characterId={audio.character_id} callId={audio.call_id} transcript={asrText} />
        )}
        {audioError && <div role="alert" style={{ fontSize: 13, color: '#ffb8ae' }}>{audioError}</div>}
        {errorMessage && (
          <div
            style={{
              fontSize: 13,
              color: '#FF453A',
              textAlign: 'center',
              maxWidth: 300,
              overflowWrap: 'anywhere',
              padding: '10px 16px',
              background: 'rgba(255, 69, 58, 0.12)',
              borderRadius: 12,
              border: '1px solid rgba(255, 69, 58, 0.2)',
            }}
          >
            {errorMessage}
          </div>
        )}

        {usage && (
          <div style={{ fontSize: 11, color: 'rgba(255,255,255,0.25)' }}>
            tokens: ↑{usage.in} ↓{usage.out}
          </div>
        )}
      </div>

      {/* 底部：控制按钮 */}
      <div style={{ display: 'flex', flexDirection: 'column', alignItems: 'center', gap: 20, width: '100%' }}>
        <div style={{ display: 'flex', gap: 'clamp(12px, 7vw, 42px)', alignItems: 'center', justifyContent: 'center' }}>
          <CallControlButton
            label={muted ? t('realtime.unmute') : t('realtime.mute')}
            active={muted}
            disabled={!isActive || !audio || audioBusy}
            onClick={() => void updateAudio({ muted: !muted })}
          >
            {muted ? <MicOff size={22} /> : <Mic size={22} />}
          </CallControlButton>

          <button
            aria-label={t('realtime.hangup')}
            onClick={handleHangup}
            style={{
              width: 68,
              height: 68,
              borderRadius: '50%',
              border: 'none',
              background: '#FF3B30',
              color: '#fff',
              cursor: 'pointer',
              boxShadow: '0 6px 24px rgba(255, 59, 48, 0.4)',
              transition: 'transform 0.15s, box-shadow 0.15s',
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'center',
            }}
            onMouseEnter={(e) => {
              e.currentTarget.style.transform = 'scale(1.08)';
              e.currentTarget.style.boxShadow = '0 8px 32px rgba(255, 59, 48, 0.55)';
            }}
            onMouseLeave={(e) => {
              e.currentTarget.style.transform = 'scale(1)';
              e.currentTarget.style.boxShadow = '0 6px 24px rgba(255, 59, 48, 0.4)';
            }}
          >
            <Phone size={28} fill="currentColor" style={{ transform: 'rotate(135deg)' }} />
          </button>

          <CallControlButton
            label={speakerOn ? t('realtime.speaker_off') : t('realtime.speaker_on')}
            active={!speakerOn}
            disabled={!isActive || !audio || audioBusy}
            onClick={() => void updateAudio({ speakerOn: !speakerOn })}
          >
            {speakerOn ? <Volume2 size={22} /> : <VolumeX size={22} />}
          </CallControlButton>
        </div>

        {isError && (
          <button
            onClick={handleRetry}
            style={{
              padding: '10px 32px',
              borderRadius: 24,
              border: '1px solid rgba(255,255,255,0.2)',
              background: 'rgba(255,255,255,0.08)',
              color: '#fff',
              fontSize: 14,
              fontWeight: 500,
              cursor: 'pointer',
              transition: 'background 0.15s',
            }}
            onMouseEnter={(e) => (e.currentTarget.style.background = 'rgba(255,255,255,0.16)')}
            onMouseLeave={(e) => (e.currentTarget.style.background = 'rgba(255,255,255,0.08)')}
          >
            {t('realtime.retry')}
          </button>
        )}
      </div>

      <style>{`
        @keyframes realtime-pulse {
          0%, 100% { transform: scale(1); }
          50% { transform: scale(1.06); }
        }
        @keyframes realtime-wave {
          0% { height: 4px; }
          100% { height: 28px; }
        }
      `}</style>
    </div>
    </>
  );
}

interface CallControlButtonProps {
  label: string;
  active?: boolean;
  disabled?: boolean;
  onClick: () => void;
  children: React.ReactNode;
}

function CallControlButton({ label, active, disabled, onClick, children }: CallControlButtonProps) {
  const [hover, setHover] = useState(false);
  return (
    <button
      onClick={onClick}
      disabled={disabled}
      style={{
        display: 'flex',
        flexDirection: 'column',
        alignItems: 'center',
        gap: 8,
        background: 'transparent',
        border: 'none',
        cursor: disabled ? 'not-allowed' : 'pointer',
        opacity: disabled ? 0.35 : 1,
      }}
    >
      <div
        style={{
          width: 56,
          height: 56,
          borderRadius: '50%',
          background: active
            ? '#fff'
            : (hover ? 'rgba(255,255,255,0.2)' : 'rgba(255,255,255,0.12)'),
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'center',
          transition: 'background 0.2s, transform 0.15s',
          transform: hover && !disabled ? 'scale(1.08)' : 'scale(1)',
        }}
        onMouseEnter={() => !disabled && setHover(true)}
        onMouseLeave={() => setHover(false)}
      >
        <div style={{ color: active ? '#1C1C1E' : '#fff', display: 'flex' }}>{children}</div>
      </div>
      <span style={{ fontSize: 11, color: 'rgba(255,255,255,0.55)' }}>{label}</span>
    </button>
  );
}

/* ===== 悬浮小窗：通话最小化时显示，可拖动并吸附边缘 ===== */
interface RealtimeCallBubbleProps {
  characterId: string;
  state: CallState;
  duration: number;
  muted: boolean;
  aiSpeaking: boolean;
  onExpand: () => void;
}

const BUBBLE_SIZE = 56;
const BUBBLE_MARGIN = 12;
const BUBBLE_TOP_MIN = 60;

function RealtimeCallBubble({ characterId, state, duration, muted, aiSpeaking, onExpand }: RealtimeCallBubbleProps) {
  const { t } = useTranslation();
  const [pos, setPos] = useState<{ x: number; y: number } | null>(null);
  const [dragging, setDragging] = useState(false);
  const containerRef = useRef<HTMLDivElement>(null);
  const dragRef = useRef<{
    startX: number; startY: number;
    origX: number; origY: number;
    moved: boolean;
    rafId: number | null;
    x: number; y: number;
  } | null>(null);

  useEffect(() => {
    if (pos !== null) return;
    const el = containerRef.current;
    if (!el) return;
    const parent = el.parentElement;
    if (!parent) return;
    const rect = parent.getBoundingClientRect();
    const x = rect.width - BUBBLE_SIZE - BUBBLE_MARGIN;
    const y = BUBBLE_TOP_MIN;
    setPos({ x, y });
  }, [pos]);

  const handlePointerDown = useCallback((e: React.PointerEvent) => {
    e.preventDefault();
    e.stopPropagation();
    const el = containerRef.current;
    if (!el) return;
    const parent = el.parentElement;
    if (!parent) return;

    const parentRect = parent.getBoundingClientRect();
    const currentX = pos?.x ?? parentRect.width - BUBBLE_SIZE - BUBBLE_MARGIN;
    const currentY = pos?.y ?? BUBBLE_TOP_MIN;

    dragRef.current = {
      startX: e.clientX,
      startY: e.clientY,
      origX: currentX,
      origY: currentY,
      moved: false,
      rafId: null,
      x: currentX,
      y: currentY,
    };

    setDragging(true);
    e.currentTarget.setPointerCapture(e.pointerId);
  }, [pos]);

  const handlePointerMove = useCallback((e: React.PointerEvent) => {
    const drag = dragRef.current;
    if (!drag) return;
    const dx = e.clientX - drag.startX;
    const dy = e.clientY - drag.startY;

    if (!drag.moved && Math.hypot(dx, dy) > 4) {
      drag.moved = true;
    }

    const el = containerRef.current;
    if (!el) return;
    const parent = el.parentElement;
    if (!parent) return;
    const parentRect = parent.getBoundingClientRect();

    let nx = drag.origX + dx;
    let ny = drag.origY + dy;

    nx = Math.max(BUBBLE_MARGIN, Math.min(nx, parentRect.width - BUBBLE_SIZE - BUBBLE_MARGIN));
    ny = Math.max(BUBBLE_TOP_MIN, Math.min(ny, parentRect.height - BUBBLE_SIZE - BUBBLE_MARGIN));

    drag.x = nx;
    drag.y = ny;

    if (drag.rafId === null) {
      drag.rafId = requestAnimationFrame(() => {
        if (dragRef.current) {
          setPos({ x: dragRef.current.x, y: dragRef.current.y });
          dragRef.current.rafId = null;
        }
      });
    }
  }, []);

  const handlePointerUp = useCallback((e: React.PointerEvent) => {
    const drag = dragRef.current;
    if (!drag) return;

    if (drag.rafId !== null) {
      cancelAnimationFrame(drag.rafId);
      drag.rafId = null;
    }

    const wasDragging = drag.moved;
    setDragging(false);

    const el = containerRef.current;
    const parent = el?.parentElement;
    if (!el || !parent) {
      dragRef.current = null;
      if (!wasDragging) onExpand();
      return;
    }

    // 吸附到最近的左右边缘
    const parentRect = parent.getBoundingClientRect();
    const centerX = drag.x + BUBBLE_SIZE / 2;
    const snapX = centerX < parentRect.width / 2
      ? BUBBLE_MARGIN
      : parentRect.width - BUBBLE_SIZE - BUBBLE_MARGIN;
    const snapY = Math.max(BUBBLE_TOP_MIN, Math.min(drag.y, parentRect.height - BUBBLE_SIZE - BUBBLE_MARGIN));

    setPos({ x: snapX, y: snapY });
    dragRef.current = null;

    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);

    if (!wasDragging) {
      onExpand();
    }
  }, [onExpand]);

  const isActive = state === 'active';
  const isConnecting = state === 'connecting';

  if (pos === null) {
    return <div ref={containerRef} style={{ position: 'absolute', top: 0, left: 0, width: BUBBLE_SIZE, height: BUBBLE_SIZE, opacity: 0 }} />;
  }

  return (
    <div
      ref={containerRef}
      role="button" tabIndex={0}
      onKeyDown={(e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); onExpand(); } }}
      aria-label={t('realtime.contact_name')}
      onPointerDown={handlePointerDown}
      onPointerMove={handlePointerMove}
      onPointerUp={handlePointerUp}
      onPointerCancel={handlePointerUp}
      style={{
        position: 'absolute',
        left: pos.x,
        top: pos.y,
        zIndex: 400,
        width: BUBBLE_SIZE,
        height: BUBBLE_SIZE,
        borderRadius: '50%',
        background: dragging ? 'linear-gradient(135deg, #7c8ff0 0%, #8a5fba 100%)' : 'linear-gradient(135deg, #667eea 0%, #764ba2 100%)',
        boxShadow: dragging
          ? '0 8px 32px rgba(102, 126, 234, 0.7), 0 4px 16px rgba(0,0,0,0.4)'
          : '0 4px 20px rgba(102, 126, 234, 0.5), 0 2px 8px rgba(0,0,0,0.3)',
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'center',
        cursor: dragging ? 'grabbing' : 'grab',
        touchAction: 'none',
        userSelect: 'none',
        transition: dragging ? 'none' : 'left 0.25s cubic-bezier(0.34, 1.56, 0.64, 1), top 0.25s cubic-bezier(0.34, 1.56, 0.64, 1), box-shadow 0.2s, background 0.2s',
        overflow: 'visible',
        transform: dragging ? 'scale(1.05)' : 'scale(1)',
      }}
      title={characterName(characterId) || t('realtime.contact_name')}
    >
      {/* 脉冲环 */}
      {(isActive || isConnecting) && !dragging && (
        <>
          <div style={{
            position: 'absolute',
            inset: -4,
            borderRadius: '50%',
            border: '2px solid rgba(102, 126, 234, 0.4)',
            animation: 'bubble-pulse 1.8s ease-out infinite',
          }} />
          <div style={{
            position: 'absolute',
            inset: -4,
            borderRadius: '50%',
            border: '2px solid rgba(102, 126, 234, 0.3)',
            animation: 'bubble-pulse 1.8s ease-out 0.6s infinite',
          }} />
        </>
      )}

      {/* 图标/文字 */}
      {isActive && muted ? <MicOff color="white" size={23} /> : isActive ? (
        <svg width="24" height="24" viewBox="0 0 24 24" fill="none">
          <rect x="9" y="3" width="6" height="11" rx="3" fill="#fff" />
          <path d="M5 11a7 7 0 0 0 14 0M12 18v3" stroke="#fff" strokeWidth="1.8" strokeLinecap="round" opacity="0.9" />
        </svg>
      ) : isConnecting ? (
        <div style={{ display: 'flex', gap: 3 }}>
          {[0, 1, 2].map((i) => (
            // 3 个静态连接动画圆点，数量固定且无业务 ID，使用 index 作为 key
            <div key={i} style={{
              width: 5, height: 5, borderRadius: '50%', background: '#fff',
              animation: `bubble-dot 1s ease-in-out ${i * 0.15}s infinite`,
            }} />
          ))}
        </div>
      ) : (
        <span style={{ fontSize: 20, fontWeight: 700, color: '#fff' }}>!</span>
      )}

      {/* 通话时长标签 */}
      {isActive && !dragging && (
        <div style={{
          position: 'absolute',
          bottom: -20,
          left: '50%',
          transform: 'translateX(-50%)',
          fontSize: 10,
          color: 'rgba(255,255,255,0.7)',
          whiteSpace: 'nowrap',
          background: 'rgba(0,0,0,0.5)',
          padding: '1px 6px',
          borderRadius: 8,
          pointerEvents: 'none',
        }}>
          {formatDuration(duration)}
        </div>
      )}

      {/* 语音状态指示点 */}
      {isActive && aiSpeaking && !dragging && (
        <div style={{
          position: 'absolute',
          bottom: 2,
          right: 2,
          width: 12,
          height: 12,
          borderRadius: '50%',
          background: '#34C759',
          border: '2px solid #764ba2',
        }} />
      )}

      <style>{`
        @keyframes bubble-pulse {
          0% { transform: scale(1); opacity: 0.8; }
          100% { transform: scale(1.5); opacity: 0; }
        }
        @keyframes bubble-dot {
          0%, 80%, 100% { transform: scale(0.6); opacity: 0.4; }
          40% { transform: scale(1); opacity: 1; }
        }
      `}</style>
    </div>
  );
}
