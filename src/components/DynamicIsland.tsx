import { useCallback, useEffect, useRef, useState, type MouseEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { emit } from '@tauri-apps/api/event';
import { useTranslation } from 'react-i18next';
import './DynamicIsland.css';

/** 与 Rust `world::music::MusicSnapshot` 的序列化结果对齐。 */
interface Music {
  title: string;
  artist: string;
  album: string;
  status: 'playing' | 'paused' | 'stopped' | 'changing' | 'closed';
  source_app: string;
  artwork_data_url?: string | null;
}

/** AUMID → 用户认得的名字；匹配不到就回落到去掉 `.exe` 的主干。 */
const SOURCE_NAMES: Array<[RegExp, string]> = [
  [/spotify/i, 'Spotify'],
  [/cloudmusic|netease/i, '网易云音乐'],
  [/qqmusic/i, 'QQ 音乐'],
  [/zunemusic|mediaplayer|music\.ui/i, '媒体播放器'],
  [/msedge|edge/i, 'Edge'],
  [/chrome/i, 'Chrome'],
  [/firefox/i, 'Firefox'],
  [/potplayer/i, 'PotPlayer'],
  [/vlc/i, 'VLC'],
];

function sourceName(sourceApp: string): string {
  const raw = sourceApp.trim();
  if (!raw) return '';
  for (const [pattern, name] of SOURCE_NAMES) if (pattern.test(raw)) return name;
  const entry = raw.split('!').pop() ?? raw;
  const stem = entry.split(/[\\/]/).pop() ?? entry;
  return stem.replace(/\.exe$/i, '');
}

/**
 * ChatWindow 顶部的灵动岛。
 *
 * 折叠态保持 126×36 / 恒定纯黑胶囊；播放时紧凑态展示封面与律动条，
 * 悬停或键盘聚焦展开详情并支持直接上一首 / 播放暂停 / 下一首控制，点击曲目区跳转来源应用。
 */
export default function DynamicIsland() {
  const { i18n } = useTranslation();
  const zh = i18n.language.startsWith('zh');
  const ja = i18n.language.startsWith('ja');
  const [music, setMusic] = useState<Music | null>(null);
  const [busy, setBusy] = useState(false);
  const [controlBusy, setControlBusy] = useState(false);
  const [failedArtwork, setFailedArtwork] = useState<string | null>(null);
  const busyRef = useRef(false);
  const controlBusyRef = useRef(false);

  useEffect(() => {
    let active = true;
    let inFlight = false;
    const read = async () => {
      if (!active || inFlight || document.hidden) return;
      inFlight = true;
      try {
        const next = await invoke<{ music: Music | null }>('companion_now_playing');
        if (active) setMusic(next?.music ?? null);
      } catch {
        // 装饰件：读不到就保持上一帧，不打扰用户
      } finally {
        inFlight = false;
      }
    };
    void read();
    const timer = window.setInterval(read, 2000);
    const onWake = () => { if (!document.hidden) void read(); };
    document.addEventListener('visibilitychange', onWake);
    window.addEventListener('focus', onWake);
    return () => {
      active = false;
      window.clearInterval(timer);
      document.removeEventListener('visibilitychange', onWake);
      window.removeEventListener('focus', onWake);
    };
  }, []);

  const open = useCallback(async () => {
    if (!music || busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      const message = await invoke<string>('companion_focus_media_source', { sourceApp: music.source_app });
      void emit('toast:show', { message, type: 'success', duration: 2000, key: Date.now() });
    } catch (error) {
      void emit('toast:show', { message: String(error), type: 'error', duration: 4000, key: Date.now() });
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }, [music]);

  const control = useCallback(async (event: MouseEvent<HTMLButtonElement>, action: 'previous' | 'play_pause' | 'next') => {
    event.stopPropagation();
    if (!music || controlBusyRef.current) return;
    controlBusyRef.current = true;
    setControlBusy(true);
    if (action === 'play_pause') {
      setMusic((prev) => prev ? { ...prev, status: prev.status === 'playing' ? 'paused' : 'playing' } : prev);
    }
    try {
      const next = await invoke<{ music: Music | null }>('companion_media_control', {
        action,
        sourceApp: music.source_app || null,
      });
      if (next?.music) {
        setMusic((prev) => ({
          ...next.music!,
          artwork_data_url: next.music!.artwork_data_url ?? prev?.artwork_data_url ?? null,
        }));
      }
    } catch (error) {
      void emit('toast:show', { message: String(error), type: 'warning', duration: 2500, key: Date.now() });
    } finally {
      controlBusyRef.current = false;
      setControlBusy(false);
    }
  }, [music]);

  const title = music?.title?.trim() ?? '';
  const live = !!title;
  const playing = music?.status === 'playing';
  const artist = music?.artist?.trim() ?? '';
  const artwork = music?.artwork_data_url;
  const artworkIcon = artwork && artwork !== failedArtwork
    ? <img src={artwork} alt="" onError={() => setFailedArtwork(artwork)} />
    : <svg width="18" height="18" viewBox="0 0 24 24" fill="currentColor"><path d="M9 4v12.2a3.5 3.5 0 1 0 2 3.1V8l8-2v8.2a3.5 3.5 0 1 0 2 3.1V2L9 4Z" /></svg>;
  const source = live ? sourceName(music!.source_app) : '';
  const target = source || (zh ? '播放器' : ja ? 'アプリ' : 'the player');
  const label = live
    ? zh ? `正在播放：${title}${artist ? ` · ${artist}` : ''}，点击打开 ${target}`
      : ja ? `再生中：${title}、クリックで ${target} を開く`
      : `Now playing: ${title}${artist ? ` · ${artist}` : ''}. Click to open ${target}`
    : undefined;

  return (
    <div
      className={'dynamic-island' + (live ? ' is-live' : '') + (playing ? ' is-playing' : '') + (busy ? ' is-busy' : '')}
      role={live ? 'group' : undefined}
      aria-label={label}
      aria-hidden={live ? undefined : true}
    >
      <div className="dynamic-island-compact" aria-hidden>
        <span className="dynamic-island-art">
          {artworkIcon}
        </span>
        <span className="dynamic-island-eq"><i /><i /><i /><i /></span>
      </div>
      <div className="dynamic-island-content">
        <button
          type="button"
          className="dynamic-island-track"
          onClick={live ? () => void open() : undefined}
          title={label}
        >
          <span className="dynamic-island-art" aria-hidden>
            {artworkIcon}
          </span>
          <span className="dynamic-island-meta">
            <span className="dynamic-island-title">{title}</span>
            <span className="dynamic-island-sub">{artist || source}</span>
          </span>
        </button>
        <div className="dynamic-island-controls" role="toolbar" aria-label={zh ? '媒体控制' : ja ? 'メディア操作' : 'Media controls'}>
          <button
            type="button"
            className="dynamic-island-btn"
            disabled={controlBusy}
            aria-label={zh ? '上一首' : ja ? '前へ' : 'Previous track'}
            title={zh ? '上一首' : ja ? '前へ' : 'Previous'}
            onClick={(e) => void control(e, 'previous')}
          >
            <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
              <path d="M6 6h2.2v12H6V6zm3.8 6 8.7-6v12L9.8 12z" />
            </svg>
          </button>
          <button
            type="button"
            className="dynamic-island-btn is-primary"
            disabled={controlBusy}
            aria-label={playing ? (zh ? '暂停' : ja ? '一時停止' : 'Pause') : (zh ? '播放' : ja ? '再生' : 'Play')}
            title={playing ? (zh ? '暂停' : ja ? '一時停止' : 'Pause') : (zh ? '播放' : ja ? '再生' : 'Play')}
            onClick={(e) => void control(e, 'play_pause')}
          >
            {playing ? (
              <svg width="15" height="15" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
                <rect x="6.5" y="5" width="3.8" height="14" rx="1.2" />
                <rect x="13.7" y="5" width="3.8" height="14" rx="1.2" />
              </svg>
            ) : (
              <svg width="15" height="15" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
                <path d="M8 5.2v13.6L19 12 8 5.2z" />
              </svg>
            )}
          </button>
          <button
            type="button"
            className="dynamic-island-btn"
            disabled={controlBusy}
            aria-label={zh ? '下一首' : ja ? '次へ' : 'Next track'}
            title={zh ? '下一首' : ja ? '次へ' : 'Next'}
            onClick={(e) => void control(e, 'next')}
          >
            <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
              <path d="M15.8 6H18v12h-2.2V6zM5.5 18V6l8.7 6-8.7 6z" />
            </svg>
          </button>
        </div>
      </div>
    </div>
  );
}
