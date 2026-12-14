import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { emit, listen, type UnlistenFn } from '@tauri-apps/api/event';
import { useTranslation } from 'react-i18next';
import {
  AlertTriangle,
  ArrowDown,
  Bell,
  CheckCircle2,
  ExternalLink,
  Flashlight,
  Moon,
  Move,
  Pin,
  ScanLine,
  Settings,
  Sparkles,
  Sun,
  Volume1,
  Volume2,
  VolumeX,
  Wifi,
  WifiOff,
  X,
} from 'lucide-react';
import { openWebsite } from '../utils/openWebsite';
import { presentApiQuotaAlert, type ApiQuotaAlert } from '../utils/apiQuotaAlerts';
import type { MovementMode } from './ChatEdgeMenu';
import './PhoneSystemTray.css';

interface VolumeSnapshot {
  level: number;
  muted: boolean;
}

interface Props {
  open: boolean;
  /** 0..1 下拉进度；拖拽期间实时跟随手势，静止时由 open 决定。 */
  pullProgress: number;
  dragging: boolean;
  batteryLevel: number | null;
  apiAlerts: ApiQuotaAlert[];
  reminderBadgeCount: number;
  onClose: () => void;
  onDismissApiAlert: (id: string) => Promise<void>;
  onClearApiAlerts: () => Promise<void>;
  onOpenReminders: () => void;
  onOpenSettings: () => void;
  onScreen: () => void;
}

function resolveMovementMode(smart: boolean, physics: boolean): MovementMode {
  if (physics) return 'gravity';
  if (smart) return 'avoid';
  return 'still';
}

/**
 * ChatWindow 顶部下拉液态玻璃系统托盘（iOS 26 Control Center 风格）。
 *
 * - 从状态栏右侧向下拖拽或点击即可拉出，覆盖当前任意手机页面（含锁屏/主屏/聊天）；
 * - 顶部持续呈现 API 额度/余额告警状态，解决一次性 toast 消失后无可见提示的问题；
 * - 集成真实的勿扰模式、语音开关、桌宠运动模式、深浅外观、系统音量滑块与常用工具。
 */
export default function PhoneSystemTray({
  open,
  pullProgress,
  dragging,
  batteryLevel,
  apiAlerts,
  reminderBadgeCount,
  onClose,
  onDismissApiAlert,
  onClearApiAlerts,
  onOpenReminders,
  onOpenSettings,
  onScreen,
}: Props) {
  const { i18n, t } = useTranslation();
  const label = (zh: string, ja: string, en: string) =>
    i18n.language.startsWith('zh') ? zh : i18n.language.startsWith('ja') ? ja : en;

  const [quietActive, setQuietActive] = useState(false);
  const [quietReason, setQuietReason] = useState<string | null>(null);
  const [networkOnline, setNetworkOnline] = useState<boolean | null>(null);
  const [ttsEnabled, setTtsEnabled] = useState(true);
  const [movement, setMovement] = useState<MovementMode>('still');
  const [darkTheme, setDarkTheme] = useState(() => document.documentElement.dataset.theme === 'dark');
  const [volume, setVolume] = useState<VolumeSnapshot>({ level: 50, muted: false });
  const [flashlight, setFlashlight] = useState(false);
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const [dismissDragY, setDismissDragY] = useState(0);

  const volumeCommitTimerRef = useRef<number | null>(null);
  const dismissSwipeRef = useRef<{ id: number; startY: number } | null>(null);
  const trayVisible = open || pullProgress > 0.01;

  const refreshState = useCallback(async () => {
    setNow(Date.now());
    setDarkTheme(document.documentElement.dataset.theme === 'dark');
    const [status, quiet, tts, smart, physics, vol] = await Promise.all([
      invoke<{ quiet_reason?: string | null; network_connected?: boolean | null }>('companion_status').catch(() => null),
      invoke<{ active?: boolean }>('companion_quiet_status').catch(() => null),
      invoke<{ enabled?: boolean }>('get_tts_config').catch(() => null),
      invoke<boolean>('get_config', { key: 'window.smart_positioning_enabled' }).catch(() => false),
      invoke<boolean>('get_config', { key: 'window.desktop_physics_enabled' }).catch(() => false),
      invoke<VolumeSnapshot>('get_system_volume').catch(() => null),
    ]);
    if (status) {
      setQuietReason(status.quiet_reason ?? null);
      if (typeof status.network_connected === 'boolean') setNetworkOnline(status.network_connected);
    }
    if (quiet && typeof quiet.active === 'boolean') {
      setQuietActive(quiet.active);
    } else if (status) {
      setQuietActive(status.quiet_reason === 'do_not_disturb');
    }
    if (tts && typeof tts.enabled === 'boolean') setTtsEnabled(tts.enabled);
    setMovement(resolveMovementMode(Boolean(smart), Boolean(physics)));
    if (vol && typeof vol.level === 'number') {
      setVolume({ level: Math.max(0, Math.min(100, Math.round(vol.level))), muted: Boolean(vol.muted) });
    }
  }, []);

  useEffect(() => {
    if (!trayVisible) return;
    void refreshState();
  }, [trayVisible, refreshState]);

  useEffect(() => {
    let active = true;
    const cleanups: UnlistenFn[] = [];
    void (async () => {
      const register = async <T,>(name: string, handler: (payload: T) => void) => {
        try {
          const off = await listen<T>(name, (event) => {
            if (active) handler(event.payload);
          });
          if (active) cleanups.push(off);
          else off();
        } catch {
          // ignore
        }
      };

      await register<{ active?: boolean }>('companion:quiet-changed', (payload) => {
        if (typeof payload?.active === 'boolean') {
          setQuietActive(payload.active);
          setQuietReason(payload.active ? 'do_not_disturb' : null);
        }
      });
      await register<{ level?: number; muted?: boolean }>('system:volume-changed', (payload) => {
        setVolume((prev) => ({
          level: typeof payload?.level === 'number' ? Math.max(0, Math.min(100, Math.round(payload.level))) : prev.level,
          muted: typeof payload?.muted === 'boolean' ? payload.muted : prev.muted,
        }));
      });
      await register('config:saved', () => {
        void refreshState();
      });
      await register<{ theme?: string }>('config:theme-changed', (payload) => {
        if (payload?.theme === 'dark' || payload?.theme === 'light') {
          setDarkTheme(payload.theme === 'dark');
        } else {
          setDarkTheme(document.documentElement.dataset.theme === 'dark');
        }
      });
    })();
    return () => {
      active = false;
      cleanups.forEach((off) => off());
    };
  }, [refreshState]);

  useEffect(() => () => {
    if (volumeCommitTimerRef.current !== null) window.clearTimeout(volumeCommitTimerRef.current);
  }, []);

  // 打开态按 Escape 优先关闭托盘
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        onClose();
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [open, onClose]);

  const toggleQuiet = async () => {
    if (busyKey) return;
    setBusyKey('quiet');
    const next = !quietActive;
    try {
      await invoke('set_companion_quiet', { enabled: next });
      setQuietActive(next);
      setQuietReason(next ? 'do_not_disturb' : null);
    } catch (error) {
      void emit('toast:show', { message: String(error), type: 'warning', duration: 3500, key: Date.now() });
    } finally {
      setBusyKey(null);
    }
  };

  const toggleVoice = async () => {
    if (busyKey) return;
    setBusyKey('voice');
    const next = !ttsEnabled;
    try {
      await invoke('set_tts_enabled_all', { enabled: next });
      setTtsEnabled(next);
    } catch (error) {
      void emit('toast:show', { message: String(error), type: 'error', duration: 3500, key: Date.now() });
    } finally {
      setBusyKey(null);
    }
  };

  const cycleMovement = async () => {
    if (busyKey) return;
    setBusyKey('movement');
    try {
      await invoke('edge_menu_action', { action: 'movement_mode' });
      const next: MovementMode = movement === 'gravity' ? 'avoid' : movement === 'avoid' ? 'still' : 'gravity';
      setMovement(next);
      void refreshState();
    } catch (error) {
      void emit('toast:show', { message: String(error), type: 'error', duration: 3500, key: Date.now() });
    } finally {
      setBusyKey(null);
    }
  };

  const toggleTheme = async () => {
    if (busyKey) return;
    setBusyKey('theme');
    const next = darkTheme ? 'light' : 'dark';
    setDarkTheme(!darkTheme);
    document.documentElement.dataset.theme = next;
    try {
      await invoke('set_config', { key: 'base.theme', value: next });
      await invoke('set_config', { key: 'base.theme_auto_solar', value: false });
      await invoke('save_config');
      await emit('config:theme-changed', { theme: next });
    } catch (error) {
      void emit('toast:show', { message: String(error), type: 'error', duration: 3500, key: Date.now() });
    } finally {
      setBusyKey(null);
    }
  };

  const toggleFlashlight = async () => {
    if (busyKey) return;
    setBusyKey('flashlight');
    const next = !flashlight;
    try {
      await invoke('set_system_flashlight', { enabled: next });
      setFlashlight(next);
    } catch (error) {
      void emit('toast:show', { message: String(error), type: 'error', duration: 4000, key: Date.now() });
    } finally {
      setBusyKey(null);
    }
  };

  const handleVolumeChange = (nextLevel: number) => {
    const clamped = Math.max(0, Math.min(100, Math.round(nextLevel)));
    setVolume((prev) => ({ level: clamped, muted: clamped > 0 ? false : prev.muted }));
    if (volumeCommitTimerRef.current !== null) window.clearTimeout(volumeCommitTimerRef.current);
    volumeCommitTimerRef.current = window.setTimeout(() => {
      volumeCommitTimerRef.current = null;
      void invoke<VolumeSnapshot>('set_system_volume', { level: clamped })
        .then((snap) => {
          if (snap && typeof snap.level === 'number') setVolume(snap);
        })
        .catch(() => {});
    }, 35);
  };

  const toggleSystemMute = async () => {
    const nextMuted = !volume.muted;
    setVolume((prev) => ({ ...prev, muted: nextMuted }));
    try {
      const snap = await invoke<VolumeSnapshot>('set_system_mute', { muted: nextMuted });
      if (snap && typeof snap.muted === 'boolean') setVolume(snap);
    } catch {
      // ignore if unsupported
    }
  };

  const effectiveProgress = dragging
    ? Math.max(0, Math.min(1, pullProgress))
    : open
      ? Math.max(0, 1 - dismissDragY / 220)
      : 0;

  if (!trayVisible) return null;

  const movementMeta =
    movement === 'gravity'
      ? { icon: ArrowDown, sub: label('重力', '重力', 'Gravity') }
      : movement === 'avoid'
        ? { icon: Move, sub: label('智能避让', '自動回避', 'Avoid') }
        : { icon: Pin, sub: label('静止', '静止', 'Still') };
  const MovementIcon = movementMeta.icon;

  const quietSubtitle = quietActive
    ? label('已开启', 'オン', 'On')
    : quietReason === 'focus'
      ? label('专注时段', '集中時間', 'Focus')
      : quietReason === 'game_companion'
        ? label('游戏陪伴', 'ゲーム中', 'Gaming')
        : label('已关闭', 'オフ', 'Off');

  const VolumeIcon = volume.muted || volume.level === 0 ? VolumeX : volume.level < 45 ? Volume1 : Volume2;
  const displayVolumePct = volume.muted ? 0 : volume.level;

  return (
    <div
      className={`phone-system-tray${open ? ' is-open' : ''}${dragging || dismissDragY > 0 ? ' is-dragging' : ''}`}
      style={{ '--tray-progress': String(effectiveProgress) } as React.CSSProperties}
      role="dialog"
      aria-modal="true"
      aria-label={label('液态玻璃系统托盘', 'システムトレイ', 'System Control Tray')}
      onClick={(event) => {
        event.stopPropagation();
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div className="phone-system-tray-scrim" onClick={onClose} aria-hidden="true" />

      <div
        className="phone-system-tray-sheet"
        onClick={(event) => event.stopPropagation()}
        onPointerDown={(event) => {
          if (!open || event.button !== 0) return;
          if ((event.target as Element).closest('button, input, a, .phone-tray-volume-track')) return;
          dismissSwipeRef.current = { id: event.pointerId, startY: event.clientY };
        }}
        onPointerMove={(event) => {
          const swipe = dismissSwipeRef.current;
          if (!swipe || swipe.id !== event.pointerId) return;
          const up = swipe.startY - event.clientY;
          if (up > 6) setDismissDragY(Math.min(180, up));
          else setDismissDragY(0);
        }}
        onPointerUp={(event) => {
          const swipe = dismissSwipeRef.current;
          if (!swipe || swipe.id !== event.pointerId) return;
          dismissSwipeRef.current = null;
          const up = swipe.startY - event.clientY;
          setDismissDragY(0);
          if (up >= 58) onClose();
        }}
        onPointerCancel={() => {
          dismissSwipeRef.current = null;
          setDismissDragY(0);
        }}
      >
        {/* 顶部概览与收起按钮（避开灵动岛安全区） */}
        <header className="phone-tray-header">
          <div className="phone-tray-status-chip phone-liquid-glass">
            {networkOnline === false ? <WifiOff size={13} /> : <Wifi size={13} />}
            <span>
              {networkOnline === false
                ? label('网络离线', 'オフライン', 'Offline')
                : label('系统托盘', 'コントロール', 'Control Tray')}
            </span>
            {batteryLevel !== null && <small>{batteryLevel}%</small>}
          </div>
          <div className="phone-tray-header-actions">
            <button
              type="button"
              className="phone-tray-orb phone-liquid-glass"
              aria-label={label('打开设置', '設定を開く', 'Open Settings')}
              onClick={() => {
                onClose();
                onOpenSettings();
              }}
            >
              <Settings size={16} />
            </button>
            <button
              type="button"
              className="phone-tray-orb phone-liquid-glass"
              aria-label={label('收起系统托盘', 'トレイを閉じる', 'Close System Tray')}
              onClick={onClose}
            >
              <X size={17} />
            </button>
          </div>
        </header>

        <div className="phone-tray-scroll">
          {/* 1. API 额度/余额持久状态卡片（液态玻璃） */}
          {apiAlerts.length > 0 ? (
            <section className="phone-tray-api-card is-alert phone-liquid-glass" aria-label={label('API 额度告警', 'API クォータ警告', 'API Quota Alerts')}>
              <div className="phone-tray-api-head">
                <span className="phone-tray-api-title">
                  <AlertTriangle size={14} />
                  <strong>
                    {label(
                      `API 额度告警 (${apiAlerts.length})`,
                      `API 残高警告 (${apiAlerts.length})`,
                      `API Quota Alerts (${apiAlerts.length})`,
                    )}
                  </strong>
                </span>
                {apiAlerts.length > 1 && (
                  <button
                    type="button"
                    className="phone-tray-api-clear"
                    onClick={() => void onClearApiAlerts()}
                  >
                    {label('全部忽略', 'すべて閉じる', 'Clear all')}
                  </button>
                )}
              </div>
              <div className="phone-tray-api-list">
                {apiAlerts.map((alert) => {
                  const info = presentApiQuotaAlert(alert, i18n.language, t, now);
                  return (
                    <div key={alert.id} className="phone-tray-api-item">
                      <div className="phone-tray-api-row">
                        <div className="phone-tray-api-copy">
                          <strong>{info.vendorName}</strong>
                          <small>
                            {info.routeSummary || alert.model} · {info.relativeTime}
                          </small>
                        </div>
                        <span className="phone-tray-api-badge">{info.badge}</span>
                      </div>
                      <div className="phone-tray-api-actions">
                        {info.consoleUrl && (
                          <button
                            type="button"
                            className="is-accent"
                            onClick={() => void openWebsite(info.consoleUrl!)}
                          >
                            <ExternalLink size={11} />
                            {label('控制台', 'コンソール', 'Console')}
                          </button>
                        )}
                        <button
                          type="button"
                          onClick={() => {
                            onClose();
                            onOpenSettings();
                          }}
                        >
                          {label('模型设置', '設定', 'Settings')}
                        </button>
                        <button
                          type="button"
                          className="is-dismiss"
                          aria-label={label('忽略此告警', 'この警告を閉じる', 'Dismiss alert')}
                          onClick={() => void onDismissApiAlert(alert.id)}
                        >
                          <X size={12} />
                        </button>
                      </div>
                    </div>
                  );
                })}
              </div>
            </section>
          ) : (
            <button
              type="button"
              className="phone-tray-api-card is-healthy phone-liquid-glass"
              onClick={() => {
                onClose();
                onOpenReminders();
              }}
            >
              <CheckCircle2 size={16} />
              <div className="phone-tray-api-copy">
                <strong>{label('API 额度正常', 'API クォータ正常', 'API Quotas Healthy')}</strong>
                <small>{label('查看全部提醒事项与额度状态', 'リマインダーと状態を表示', 'View reminders & quota status')}</small>
              </div>
              <span className="phone-tray-api-chevron" aria-hidden="true">›</span>
            </button>
          )}

          {/* 2. 2×2 核心控制液态玻璃磁贴 */}
          <div className="phone-tray-grid">
            <button
              type="button"
              className={`phone-tray-tile phone-liquid-glass${quietActive ? ' is-active is-quiet' : ''}`}
              aria-pressed={quietActive}
              disabled={busyKey === 'quiet'}
              onClick={() => void toggleQuiet()}
            >
              <span className="phone-tray-tile-icon"><Moon size={19} /></span>
              <span className="phone-tray-tile-copy">
                <strong>{label('勿扰模式', 'おやすみ', 'Quiet')}</strong>
                <small>{quietSubtitle}</small>
              </span>
            </button>

            <button
              type="button"
              className={`phone-tray-tile phone-liquid-glass${ttsEnabled ? ' is-active is-voice' : ''}`}
              aria-pressed={ttsEnabled}
              disabled={busyKey === 'voice'}
              onClick={() => void toggleVoice()}
            >
              <span className="phone-tray-tile-icon">{ttsEnabled ? <Volume2 size={19} /> : <VolumeX size={19} />}</span>
              <span className="phone-tray-tile-copy">
                <strong>{label('语音朗读', '音声読み上げ', 'Voice TTS')}</strong>
                <small>{ttsEnabled ? label('已开启', 'オン', 'On') : label('已关闭', 'オフ', 'Off')}</small>
              </span>
            </button>

            <button
              type="button"
              className={`phone-tray-tile phone-liquid-glass${movement !== 'still' ? ' is-active is-move' : ''}`}
              aria-pressed={movement !== 'still'}
              disabled={busyKey === 'movement'}
              onClick={() => void cycleMovement()}
            >
              <span className="phone-tray-tile-icon"><MovementIcon size={19} /></span>
              <span className="phone-tray-tile-copy">
                <strong>{label('桌宠运动', 'ペット動作', 'Movement')}</strong>
                <small>{movementMeta.sub}</small>
              </span>
            </button>

            <button
              type="button"
              className={`phone-tray-tile phone-liquid-glass${darkTheme ? ' is-active is-theme' : ''}`}
              aria-pressed={darkTheme}
              disabled={busyKey === 'theme'}
              onClick={() => void toggleTheme()}
            >
              <span className="phone-tray-tile-icon">{darkTheme ? <Moon size={19} /> : <Sun size={19} />}</span>
              <span className="phone-tray-tile-copy">
                <strong>{label('界面外观', '外観モード', 'Appearance')}</strong>
                <small>{darkTheme ? label('深色', 'ダーク', 'Dark') : label('浅色', 'ライト', 'Light')}</small>
              </span>
            </button>
          </div>

          {/* 3. 系统音量液态玻璃胶囊滑块 */}
          <div className="phone-tray-volume phone-liquid-glass">
            <button
              type="button"
              className="phone-tray-volume-mute"
              aria-label={volume.muted ? label('取消静音', 'ミュート解除', 'Unmute') : label('静音', 'ミュート', 'Mute')}
              aria-pressed={volume.muted}
              onClick={() => void toggleSystemMute()}
            >
              <VolumeIcon size={18} />
            </button>
            <div className="phone-tray-volume-track">
              <div
                className="phone-tray-volume-fill"
                style={{ width: `${displayVolumePct}%` }}
                aria-hidden="true"
              />
              <input
                type="range"
                min={0}
                max={100}
                value={displayVolumePct}
                aria-label={label('系统音量', 'システム音量', 'System volume')}
                onChange={(event) => handleVolumeChange(Number(event.target.value))}
              />
            </div>
            <span className="phone-tray-volume-pct">{displayVolumePct}%</span>
          </div>

          {/* 4. 底部快捷液态玻璃圆球栏 */}
          <div className="phone-tray-utility-row">
            <button
              type="button"
              className={`phone-tray-utility phone-liquid-glass${flashlight ? ' is-active' : ''}`}
              aria-pressed={flashlight}
              disabled={busyKey === 'flashlight'}
              aria-label={label('闪光灯', 'フラッシュ', 'Flashlight')}
              onClick={() => void toggleFlashlight()}
            >
              <Flashlight size={19} />
              <span>{label('闪光灯', 'ライト', 'Torch')}</span>
            </button>

            <button
              type="button"
              className="phone-tray-utility phone-liquid-glass"
              aria-label={label('截屏分析', '画面分析', 'Screen Scan')}
              onClick={() => {
                onClose();
                onScreen();
              }}
            >
              <ScanLine size={19} />
              <span>{label('截屏', '画面', 'Scan')}</span>
            </button>

            <button
              type="button"
              className={`phone-tray-utility phone-liquid-glass${reminderBadgeCount > 0 ? ' has-badge' : ''}`}
              aria-label={label('提醒事项', 'リマインダー', 'Reminders')}
              onClick={() => {
                onClose();
                onOpenReminders();
              }}
            >
              <Bell size={19} />
              {reminderBadgeCount > 0 && (
                <b className="phone-tray-utility-badge">
                  {reminderBadgeCount > 99 ? '99+' : reminderBadgeCount}
                </b>
              )}
              <span>{label('提醒', '予定', 'Alerts')}</span>
            </button>

            <button
              type="button"
              className="phone-tray-utility phone-liquid-glass"
              aria-label={label('详情与空间', '詳細', 'Details')}
              onClick={() => {
                onClose();
                void emit('tray:menu_action', { action: 'memory' });
              }}
            >
              <Sparkles size={19} />
              <span>{label('详情', '詳細', 'Space')}</span>
            </button>
          </div>
        </div>

        {/* 底部上滑收起指示条 */}
        <button
          type="button"
          className="phone-tray-grabber"
          aria-label={label('上滑或点击收起系统托盘', 'トレイを閉じる', 'Collapse system tray')}
          onClick={onClose}
        >
          <span />
        </button>
      </div>
    </div>
  );
}
