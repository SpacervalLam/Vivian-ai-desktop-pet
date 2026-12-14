/**
 * 全局语音气泡互斥播放控制器：
 * 确保同一时刻仅有一条语音消息在播放，点击另一条时自动暂停前一条，
 * 并向订阅者广播播放状态与进度（0..1）。
 */

export interface VoicePlaybackState {
  activeId: string | null;
  playing: boolean;
  progress: number;
}

type Listener = (state: VoicePlaybackState) => void;

let activeId: string | null = null;
let audio: HTMLAudioElement | null = null;
let progress = 0;
const listeners = new Set<Listener>();

function emitState() {
  const snapshot: VoicePlaybackState = {
    activeId,
    playing: !!audio && !audio.paused,
    progress,
  };
  listeners.forEach((fn) => fn(snapshot));
}

export function getVoicePlaybackState(): VoicePlaybackState {
  return {
    activeId,
    playing: !!audio && !audio.paused,
    progress,
  };
}

export function subscribeVoicePlayback(listener: Listener): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function stopVoicePlayback(id?: string): void {
  if (id && activeId !== id) return;
  if (audio) {
    audio.pause();
    audio.src = '';
    audio = null;
  }
  activeId = null;
  progress = 0;
  emitState();
}

export function toggleVoicePlayback(id: string, src: string): void {
  if (activeId === id && audio) {
    if (audio.paused) {
      void audio.play().then(() => emitState()).catch(() => stopVoicePlayback(id));
    } else {
      audio.pause();
      emitState();
    }
    return;
  }

  stopVoicePlayback();
  const next = new Audio(src);
  activeId = id;
  audio = next;
  progress = 0;

  next.addEventListener('timeupdate', () => {
    if (audio !== next) return;
    progress = next.duration > 0 ? Math.min(1, next.currentTime / next.duration) : 0;
    emitState();
  });
  next.addEventListener('ended', () => {
    if (audio !== next) return;
    stopVoicePlayback(id);
  });
  next.addEventListener('error', () => {
    if (audio !== next) return;
    stopVoicePlayback(id);
  });

  void next.play().then(() => emitState()).catch(() => stopVoicePlayback(id));
}
