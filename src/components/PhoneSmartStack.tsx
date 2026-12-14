import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { useTranslation } from 'react-i18next';
import {
  AlertTriangle,
  Bell,
  CalendarClock,
  Check,
  CheckCircle2,
  Clock,
  CloudSun,
  ExternalLink,
  Plus,
  RefreshCw,
  Settings,
  Trash2,
  X,
} from 'lucide-react';
import { openWebsite } from '../utils/openWebsite';
import {
  presentApiQuotaAlert,
  type ApiQuotaAlert,
} from '../utils/apiQuotaAlerts';
import './PhoneSmartStack.css';

export interface SmartStackWeatherSource {
  source?: string;
  temp_max?: number | null;
  temp_min?: number | null;
  humidity_pct?: number | null;
  attribution_url?: string;
}

export interface SmartStackWeather {
  temperature: number;
  feels_like?: number;
  description: string;
  humidity?: number;
  wind_speed?: number;
  weather_code?: number;
  is_day?: boolean | null;
  sunrise_hour?: number | null;
  sunset_hour?: number | null;
  weather_source?: string;
  cached_at?: number;
  sources?: SmartStackWeatherSource[];
  air_quality?: { aqi?: number | null; pm2_5_ug_m3?: number | null; standard?: string; source?: string } | null;
}

export interface ReminderNoticeRecord {
  id: string;
  task_id: string;
  character_id: string;
  content: string;
  delivery_id: string;
  scheduled_time: number;
  created_at: number;
  important: boolean;
}

export interface ScheduledTaskRecord {
  id: string;
  task_type?: string;
  scheduled_time: number;
  message?: string | null;
  status?: string;
  repeat_interval?: number | null;
  daily_local_time?: string | null;
  priority?: string;
}

export interface TodoItemRecord {
  id: string;
  title: string;
  description?: string;
  completed?: boolean;
  priority?: number;
  created_at?: number;
  due_date?: string | null;
  event_time?: string | null;
}

export type SmartStackFace = 'weather' | 'reminders';

function weatherToneClass(weather: SmartStackWeather | null): string {
  if (!weather) return 'is-cloudy';
  if (weather.is_day === false) return 'is-night';
  const code = weather.weather_code ?? 0;
  if (code >= 95) return 'is-storm';
  if ((code >= 71 && code <= 77) || code === 85 || code === 86) return 'is-snow';
  if ((code >= 51 && code <= 67) || (code >= 80 && code <= 82)) return 'is-rain';
  if (code === 45 || code === 48) return 'is-fog';
  if (code === 2 || code === 3) return 'is-cloudy';
  return 'is-clear';
}

function formatShortTime(unixSeconds: number, language: string): string {
  if (!Number.isFinite(unixSeconds) || unixSeconds <= 0) return '';
  const date = new Date(unixSeconds * 1000);
  const now = new Date();
  const sameDay =
    date.getFullYear() === now.getFullYear()
    && date.getMonth() === now.getMonth()
    && date.getDate() === now.getDate();
  const hh = String(date.getHours()).padStart(2, '0');
  const mm = String(date.getMinutes()).padStart(2, '0');
  if (sameDay) return `${hh}:${mm}`;
  const month = date.getMonth() + 1;
  const day = date.getDate();
  return language.startsWith('zh') || language.startsWith('ja')
    ? `${month}/${day} ${hh}:${mm}`
    : `${month}/${day} ${hh}:${mm}`;
}

export function usePhoneRemindersData(active: boolean) {
  const [notices, setNotices] = useState<ReminderNoticeRecord[]>([]);
  const [tasks, setTasks] = useState<ScheduledTaskRecord[]>([]);
  const [todos, setTodos] = useState<TodoItemRecord[]>([]);
  const [loading, setLoading] = useState(false);

  const refresh = useCallback(async () => {
    setLoading(true);
    try {
      const [nextNotices, nextTasks, nextTodos] = await Promise.all([
        invoke<ReminderNoticeRecord[]>('pending_reminder_notices').catch(() => []),
        invoke<{ tasks?: ScheduledTaskRecord[] }>('list_scheduled_tasks').catch(() => ({ tasks: [] })),
        invoke<{ items?: TodoItemRecord[] }>('list_todos', { includeCompleted: false }).catch(() => ({ items: [] })),
      ]);
      setNotices(Array.isArray(nextNotices) ? nextNotices : []);
      const rawTasks = Array.isArray(nextTasks?.tasks) ? nextTasks.tasks : [];
      setTasks(
        rawTasks
          .filter((item) => {
            const status = String(item.status ?? 'pending').toLowerCase();
            const type = String(item.task_type ?? 'reminder').toLowerCase();
            return (status === 'pending' || status === 'paused') && type === 'reminder' && Boolean(item.message?.trim());
          })
          .sort((a, b) => (a.scheduled_time ?? 0) - (b.scheduled_time ?? 0)),
      );
      const rawTodos = Array.isArray(nextTodos?.items) ? nextTodos.items : [];
      setTodos(rawTodos.filter((item) => !item.completed && Boolean(item.title?.trim())));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!active) return;
    let alive = true;
    const cleanups: UnlistenFn[] = [];
    const run = () => {
      if (alive) void refresh();
    };
    void (async () => {
      for (const name of ['reminder:deliver', 'reminder:changed', 'scheduler:changed', 'todo:changed']) {
        try {
          const off = await listen(name, run);
          if (alive) cleanups.push(off);
          else off();
        } catch {
          // ignore
        }
      }
      run();
    })();
    return () => {
      alive = false;
      cleanups.forEach((off) => off());
    };
  }, [active, refresh]);

  return { notices, tasks, todos, loading, refresh };
}

interface SmartStackProps {
  weather: SmartStackWeather | null;
  city: string;
  now: Date;
  apiAlerts: ApiQuotaAlert[];
  notices: ReminderNoticeRecord[];
  tasks: ScheduledTaskRecord[];
  todos: TodoItemRecord[];
  editing: boolean;
  hidden: boolean;
  style?: CSSProperties;
  onOpenWeather: () => void;
  onOpenReminders: () => void;
}

/**
 * iOS Smart Stack 风格的多重组件（天气 / 提醒事项）。
 *
 * - 鼠标悬停滚动滚轮可丝滑切换卡片，并阻止滚轮事件冒泡到主屏翻页；
 * - 存在新的 API 额度/余额告警时自动智能轮播到「提醒事项」面，避免 toast 消失后遗漏；
 * - 维持单个 `<button>` 语义壳体，确保编辑态拖拽、搜索隐藏与既有主屏测试完全兼容。
 */
export function PhoneSmartStack({
  weather,
  city,
  now,
  apiAlerts,
  notices,
  tasks,
  todos,
  editing,
  hidden,
  style,
  onOpenWeather,
  onOpenReminders,
}: SmartStackProps) {
  const { i18n, t } = useTranslation();
  const label = (zh: string, ja: string, en: string) =>
    i18n.language.startsWith('zh') ? zh : i18n.language.startsWith('ja') ? ja : en;

  const [face, setFace] = useState<SmartStackFace>(() => (apiAlerts.length > 0 ? 'reminders' : 'weather'));
  const [nudge, setNudge] = useState<'top' | 'bottom' | null>(null);
  const stackRef = useRef<HTMLButtonElement>(null);
  const wheelAccumRef = useRef(0);
  const lastSwitchAtRef = useRef(-Infinity);
  const nudgeTimerRef = useRef<number | null>(null);
  const faceRef = useRef<SmartStackFace>(face);
  faceRef.current = face;

  const alertSignature = useMemo(
    () => apiAlerts.map((item) => `${item.id}:${item.last_seen_at}:${item.occurrences}`).join('|'),
    [apiAlerts],
  );
  const prevAlertSigRef = useRef<string>(alertSignature);

  // 智能轮播：当出现新的 API 额度/余额告警（或首次挂载时已有未处理告警）自动切到提醒事项面
  useEffect(() => {
    if (alertSignature && alertSignature !== prevAlertSigRef.current) {
      setFace('reminders');
    }
    prevAlertSigRef.current = alertSignature;
  }, [alertSignature]);

  useEffect(() => () => {
    if (nudgeTimerRef.current !== null) window.clearTimeout(nudgeTimerRef.current);
  }, []);

  const triggerNudge = useCallback((edge: 'top' | 'bottom') => {
    setNudge(edge);
    if (nudgeTimerRef.current !== null) window.clearTimeout(nudgeTimerRef.current);
    nudgeTimerRef.current = window.setTimeout(() => {
      nudgeTimerRef.current = null;
      setNudge(null);
    }, 220);
  }, []);

  const stepFace = useCallback((direction: 1 | -1) => {
    const current = faceRef.current;
    if (direction > 0) {
      if (current === 'weather') setFace('reminders');
      else triggerNudge('bottom');
    } else if (current === 'reminders') {
      setFace('weather');
    } else {
      triggerNudge('top');
    }
  }, [triggerNudge]);

  // 非 passive 滚轮监听：悬停在组件上滚轮滚动时拦截冒泡与默认滚动，仅切换多重组件卡片
  useEffect(() => {
    const element = stackRef.current;
    if (!element) return;
    const handleWheel = (event: WheelEvent) => {
      if (editing) return;
      const rawDelta = Math.abs(event.deltaY) >= Math.abs(event.deltaX) ? event.deltaY : event.deltaX;
      if (!rawDelta) return;
      event.preventDefault();
      event.stopPropagation();

      const nowTs = event.timeStamp || performance.now();
      if (nowTs - lastSwitchAtRef.current < 260) return;

      const scale = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? 120 : 1;
      const delta = rawDelta * scale;
      if (Math.sign(delta) !== Math.sign(wheelAccumRef.current)) {
        wheelAccumRef.current = 0;
      }
      wheelAccumRef.current += delta;

      if (Math.abs(wheelAccumRef.current) >= 24) {
        const direction: 1 | -1 = wheelAccumRef.current > 0 ? 1 : -1;
        wheelAccumRef.current = 0;
        lastSwitchAtRef.current = nowTs;
        stepFace(direction);
      }
    };
    element.addEventListener('wheel', handleWheel, { passive: false });
    return () => element.removeEventListener('wheel', handleWheel);
  }, [editing, stepFace]);

  const totalCount = apiAlerts.length + notices.length + tasks.length + todos.length;
  const hasApiAlert = apiAlerts.length > 0;

  const previewRows = useMemo(() => {
    const rows: Array<{
      key: string;
      tone: 'alert' | 'notice' | 'reminder';
      title: string;
      meta?: string;
    }> = [];

    for (const alert of apiAlerts) {
      if (rows.length >= 3) break;
      const presented = presentApiQuotaAlert(alert, i18n.language, t, now.getTime());
      rows.push({
        key: `api:${alert.id}`,
        tone: 'alert',
        title: presented.vendorName,
        meta: presented.badge,
      });
    }
    for (const notice of notices) {
      if (rows.length >= 3) break;
      rows.push({
        key: `notice:${notice.id}`,
        tone: 'notice',
        title: notice.content,
        meta: formatShortTime(notice.scheduled_time, i18n.language),
      });
    }
    for (const task of tasks) {
      if (rows.length >= 3) break;
      rows.push({
        key: `task:${task.id}`,
        tone: 'reminder',
        title: task.message ?? '',
        meta: formatShortTime(task.scheduled_time, i18n.language),
      });
    }
    for (const todo of todos) {
      if (rows.length >= 3) break;
      rows.push({
        key: `todo:${todo.id}`,
        tone: 'reminder',
        title: todo.title,
        meta: todo.due_date || undefined,
      });
    }
    return rows;
  }, [apiAlerts, notices, tasks, todos, i18n.language, t, now]);

  const activeName =
    face === 'weather'
      ? label('天气', '天気', 'Weather')
      : label('提醒事项', 'リマインダー', 'Reminders');

  return (
    <div
      className="phone-widget-cell phone-smart-stack-cell"
      hidden={hidden}
      data-home-item="weather"
      draggable={editing}
      style={style}
    >
      <button
        ref={stackRef}
        type="button"
        className={`phone-smart-stack${face === 'reminders' ? ' is-reminders' : ' is-weather'}${hasApiAlert ? ' has-api-alert' : ''}${nudge ? ` is-nudge-${nudge}` : ''}`}
        data-stack-face={face}
        aria-label={activeName}
        title={label('滚轮切换天气 / 提醒事项', 'ホイールで天気 / リマインダーを切替', 'Scroll to switch Weather / Reminders')}
        onClick={() => {
          if (face === 'weather') onOpenWeather();
          else onOpenReminders();
        }}
        onKeyDown={(event) => {
          if (editing) return;
          if (event.key === 'ArrowDown') {
            event.preventDefault();
            stepFace(1);
          } else if (event.key === 'ArrowUp') {
            event.preventDefault();
            stepFace(-1);
          }
        }}
      >
        <div className="phone-smart-stack-track">
          {/* Face 0: 天气 */}
          <div className={`phone-smart-stack-slide phone-weather-widget ${weatherToneClass(weather)}`} aria-hidden={face !== 'weather'}>
            <span className="phone-weather-city">
              {city || label('本地天气', '現在地の天気', 'Local weather')} <span>↗</span>
            </span>
            <strong>{weather ? Math.round(weather.temperature) : '—'}°</strong>
            <CloudSun size={22} fill="white" />
            <span>{weather?.description || label('暂无天气数据', '天気情報なし', 'Weather unavailable')}</span>
            <small>
              {weather?.sources?.[0]?.temp_max != null
                ? `${label('最高', '最高', 'H:')}${Math.round(weather.sources[0].temp_max)}° `
                : ''}
              {weather?.sources?.[0]?.temp_min != null
                ? `${label('最低', '最低', 'L:')}${Math.round(weather.sources[0].temp_min)}°`
                : ''}
            </small>
          </div>

          {/* Face 1: 提醒事项（API 额度告警 + 待办与日程提醒） */}
          <div className={`phone-smart-stack-slide phone-reminders-widget${hasApiAlert ? ' has-alert' : ''}`} aria-hidden={face !== 'reminders'}>
            <div className="phone-reminders-widget-head">
              <span className="phone-reminders-widget-title">
                {hasApiAlert ? <AlertTriangle size={13} /> : <Bell size={13} />}
                <span>{hasApiAlert ? label('额度提醒', '残高警告', 'API Alert') : label('提醒事项', 'リマインダー', 'Reminders')}</span>
              </span>
              <strong className={hasApiAlert ? 'is-alert' : undefined}>{totalCount}</strong>
            </div>

            {previewRows.length > 0 ? (
              <ul className="phone-reminders-widget-list">
                {previewRows.map((row) => (
                  <li key={row.key} className={`is-${row.tone}`}>
                    <i aria-hidden="true" />
                    <span className="phone-reminders-widget-text">{row.title}</span>
                    {row.meta && <em className="phone-reminders-widget-meta">{row.meta}</em>}
                  </li>
                ))}
              </ul>
            ) : (
              <div className="phone-reminders-widget-empty">
                <CheckCircle2 size={20} strokeWidth={1.8} />
                <span>{label('暂无提醒事项', 'リマインダーなし', 'All clear')}</span>
                <small>{label('API 额度正常', 'API 残高正常', 'API quotas OK')}</small>
              </div>
            )}
          </div>
        </div>

        {/* 右侧 iOS 智能叠放竖向页码指示条（点击亦可切换卡片） */}
        <span
          className="phone-smart-stack-dots"
          aria-hidden="true"
          onClick={(event) => {
            event.stopPropagation();
            if (!editing) setFace((prev) => (prev === 'weather' ? 'reminders' : 'weather'));
          }}
        >
          <i className={face === 'weather' ? 'is-active' : undefined} />
          <i className={`${face === 'reminders' ? 'is-active' : ''}${hasApiAlert ? ' is-alert' : ''}`.trim()} />
        </span>

        {/* 当停留在天气面但有未处理的 API 额度告警时，右上角给一枚克制的橙红提示点 */}
        {face === 'weather' && hasApiAlert && (
          <span className="phone-smart-stack-alert-dot" aria-hidden="true" />
        )}
      </button>

      <span className="phone-smart-stack-caption">
        {activeName}
        {hasApiAlert && <b className="phone-smart-stack-caption-badge">{apiAlerts.length}</b>}
      </span>
    </div>
  );
}

interface RemindersPageProps {
  apiAlerts: ApiQuotaAlert[];
  notices: ReminderNoticeRecord[];
  tasks: ScheduledTaskRecord[];
  todos: TodoItemRecord[];
  loading: boolean;
  now: Date;
  onBack: () => void;
  onSettings: () => void;
  onRefresh: () => void;
  onDismissAlert: (id: string) => Promise<void>;
  onClearAlerts: () => Promise<void>;
}

/**
 * 手机内置全屏「提醒事项」页面：集中呈现持久 API 额度/余额告警、待确认提醒与待办事项。
 */
export function RemindersPage({
  apiAlerts,
  notices,
  tasks,
  todos,
  loading,
  now,
  onBack,
  onSettings,
  onRefresh,
  onDismissAlert,
  onClearAlerts,
}: RemindersPageProps) {
  const { i18n, t } = useTranslation();
  const label = (zh: string, ja: string, en: string) =>
    i18n.language.startsWith('zh') ? zh : i18n.language.startsWith('ja') ? ja : en;

  const [busyId, setBusyId] = useState<string | null>(null);
  const [newTodo, setNewTodo] = useState('');
  const [adding, setAdding] = useState(false);
  const [actionError, setActionError] = useState('');

  const handleAcknowledge = async (id: string, snooze: boolean) => {
    if (busyId) return;
    setBusyId(id);
    setActionError('');
    try {
      await invoke('acknowledge_reminder_notice', { noticeId: id, snooze });
      onRefresh();
    } catch (error) {
      setActionError(String(error));
    } finally {
      setBusyId(null);
    }
  };

  const handleCompleteTodo = async (id: string) => {
    if (busyId) return;
    setBusyId(id);
    setActionError('');
    try {
      await invoke('complete_todo_item', { id });
      onRefresh();
    } catch (error) {
      setActionError(String(error));
    } finally {
      setBusyId(null);
    }
  };

  const handleCancelTask = async (id: string) => {
    if (busyId) return;
    setBusyId(id);
    setActionError('');
    try {
      await invoke('cancel_scheduled_task', { id });
      onRefresh();
    } catch (error) {
      setActionError(String(error));
    } finally {
      setBusyId(null);
    }
  };

  const handleAddTodo = async (event: React.FormEvent) => {
    event.preventDefault();
    const title = newTodo.trim();
    if (!title || adding) return;
    setAdding(true);
    setActionError('');
    try {
      await invoke('add_todo_item', { title });
      setNewTodo('');
      onRefresh();
    } catch (error) {
      setActionError(String(error));
    } finally {
      setAdding(false);
    }
  };

  const renderSectionHeader = (icon: ReactNode, title: string, extra?: ReactNode) => (
    <div className="phone-reminders-section-head">
      <div className="phone-reminders-section-title">
        {icon}
        <h2>{title}</h2>
      </div>
      {extra}
    </div>
  );

  return (
    <section
      className="phone-app-page phone-reminders-page"
      aria-label={label('提醒事项', 'リマインダー', 'Reminders')}
    >
      <header className="phone-app-page-nav">
        <button
          type="button"
          className="phone-app-back phone-liquid-glass"
          aria-label={label('返回主屏', 'ホームに戻る', 'Back to home')}
          onClick={onBack}
        >
          <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round">
            <path d="M15 19l-7-7 7-7" />
          </svg>
        </button>
        <span className="phone-app-page-title">{label('提醒事项', 'リマインダー', 'Reminders')}</span>
        <button
          type="button"
          className="phone-app-back phone-liquid-glass"
          aria-label={label('刷新提醒', 'リマインダーを更新', 'Refresh reminders')}
          onClick={onRefresh}
        >
          <RefreshCw size={17} className={loading ? 'is-spinning' : undefined} />
        </button>
      </header>

      <div className="phone-reminders-scroll">
        {actionError && <p className="phone-reminders-error" role="alert">{actionError}</p>}

        {/* 1. API 额度与余额持久提醒 */}
        <section className="phone-reminders-section">
          {renderSectionHeader(
            <AlertTriangle size={15} className={apiAlerts.length > 0 ? 'is-alert-icon' : 'is-ok-icon'} />,
            label('API 额度状态', 'API クォータ状態', 'API Quota Status'),
            apiAlerts.length > 1 ? (
              <button
                type="button"
                className="phone-reminders-clear-btn"
                onClick={() => void onClearAlerts()}
              >
                {label('全部忽略', 'すべて閉じる', 'Clear all')}
              </button>
            ) : null,
          )}

          {apiAlerts.length > 0 ? (
            <div className="phone-reminders-alert-list">
              {apiAlerts.map((alert) => {
                const info = presentApiQuotaAlert(alert, i18n.language, t, now.getTime());
                return (
                  <article key={alert.id} className="phone-reminders-alert-card">
                    <div className="phone-reminders-alert-top">
                      <div className="phone-reminders-alert-identity">
                        <strong>{info.vendorName}</strong>
                        {alert.model && <small>{alert.model}</small>}
                      </div>
                      <span className={`phone-reminders-alert-pill is-${alert.error_kind}`}>
                        {info.badge}
                      </span>
                    </div>
                    <p className="phone-reminders-alert-desc">{info.summary}</p>
                    <div className="phone-reminders-alert-meta">
                      {info.routeSummary && <span>{label('受影响路由：', '対象ルート：', 'Routes: ')}{info.routeSummary}</span>}
                      <span>
                        {info.relativeTime}
                        {alert.occurrences > 1 ? ` · ${alert.occurrences}${label(' 次', ' 回', 'x')}` : ''}
                      </span>
                    </div>
                    <div className="phone-reminders-alert-actions">
                      {info.consoleUrl && (
                        <button
                          type="button"
                          className="is-primary"
                          onClick={() => void openWebsite(info.consoleUrl!)}
                        >
                          <ExternalLink size={12} />
                          {label('前往控制台', 'コンソールを開く', 'Open Console')}
                        </button>
                      )}
                      <button type="button" onClick={onSettings}>
                        <Settings size={12} />
                        {label('模型设置', 'モデル設定', 'Settings')}
                      </button>
                      <button
                        type="button"
                        className="is-dismiss"
                        aria-label={label('忽略告警', 'アラートを閉じる', 'Dismiss alert')}
                        onClick={() => void onDismissAlert(alert.id)}
                      >
                        <X size={13} />
                        {label('忽略', '閉じる', 'Dismiss')}
                      </button>
                    </div>
                  </article>
                );
              })}
            </div>
          ) : (
            <div className="phone-reminders-ok-card">
              <CheckCircle2 size={17} />
              <span>{label('所有已使用 API 额度与余额均正常', '使用中の API 残高はすべて正常です', 'All active API quotas look healthy')}</span>
            </div>
          )}
        </section>

        {/* 2. 待确认到期提醒 */}
        {notices.length > 0 && (
          <section className="phone-reminders-section">
            {renderSectionHeader(
              <Bell size={15} className="is-notice-icon" />,
              label('待确认提醒', '未確認のリマインダー', 'Pending Notices'),
            )}
            <div className="phone-reminders-card-group">
              {notices.map((notice) => (
                <article key={notice.id} className="phone-reminders-notice-card">
                  <div className="phone-reminders-notice-copy">
                    <small>{formatShortTime(notice.scheduled_time, i18n.language)}</small>
                    <p>{notice.content}</p>
                  </div>
                  <div className="phone-reminders-notice-actions">
                    <button
                      type="button"
                      className="is-primary"
                      disabled={busyId !== null}
                      onClick={() => void handleAcknowledge(notice.id, false)}
                    >
                      {label('知道了', '確認した', 'Got it')}
                    </button>
                    <button
                      type="button"
                      disabled={busyId !== null}
                      onClick={() => void handleAcknowledge(notice.id, true)}
                    >
                      {label('5 分钟后', '5分後', 'Snooze 5m')}
                    </button>
                  </div>
                </article>
              ))}
            </div>
          </section>
        )}

        {/* 3. 定时日程提醒 */}
        <section className="phone-reminders-section">
          {renderSectionHeader(
            <CalendarClock size={15} className="is-schedule-icon" />,
            label('定时提醒', '予定リマインダー', 'Scheduled'),
          )}
          {tasks.length > 0 ? (
            <div className="phone-reminders-card-group">
              {tasks.map((task) => (
                <div key={task.id} className="phone-reminders-row">
                  <Clock size={15} className="phone-reminders-row-icon" />
                  <div className="phone-reminders-row-copy">
                    <span>{task.message}</span>
                    <small>
                      {formatShortTime(task.scheduled_time, i18n.language)}
                      {task.daily_local_time ? ` · ${label('每天', '毎日', 'Daily')} ${task.daily_local_time}` : ''}
                    </small>
                  </div>
                  <button
                    type="button"
                    className="phone-reminders-row-delete"
                    disabled={busyId !== null}
                    aria-label={label('取消提醒', 'リマインダーをキャンセル', 'Cancel reminder')}
                    onClick={() => void handleCancelTask(task.id)}
                  >
                    <Trash2 size={14} />
                  </button>
                </div>
              ))}
            </div>
          ) : (
            <p className="phone-reminders-muted">{label('暂无即将到来的定时提醒', '予定中のリマインダーはありません', 'No upcoming scheduled reminders')}</p>
          )}
        </section>

        {/* 4. 待办事项 */}
        <section className="phone-reminders-section">
          {renderSectionHeader(
            <CheckCircle2 size={15} className="is-todo-icon" />,
            label('待办事项', 'ToDo', 'To-Dos'),
          )}
          <form className="phone-reminders-add" onSubmit={handleAddTodo}>
            <input
              value={newTodo}
              onChange={(event) => setNewTodo(event.target.value)}
              maxLength={120}
              placeholder={label('添加新提醒事项…', '新しいリマインダーを追加…', 'New reminder…')}
              aria-label={label('添加新提醒事项', '新しいリマインダーを追加', 'Add new reminder')}
            />
            <button type="submit" disabled={adding || !newTodo.trim()} aria-label={label('添加', '追加', 'Add')}>
              <Plus size={16} />
            </button>
          </form>
          {todos.length > 0 ? (
            <div className="phone-reminders-card-group">
              {todos.map((todo) => (
                <div key={todo.id} className="phone-reminders-row">
                  <button
                    type="button"
                    className="phone-reminders-check"
                    disabled={busyId !== null}
                    aria-label={label('完成待办：', '完了にする：', 'Complete: ') + todo.title}
                    onClick={() => void handleCompleteTodo(todo.id)}
                  >
                    <Check size={12} />
                  </button>
                  <div className="phone-reminders-row-copy">
                    <span>{todo.title}</span>
                    {(todo.due_date || todo.event_time) && (
                      <small>{[todo.due_date, todo.event_time].filter(Boolean).join(' · ')}</small>
                    )}
                  </div>
                </div>
              ))}
            </div>
          ) : (
            <p className="phone-reminders-muted">{label('暂无待办事项', '未完了の項目はありません', 'No open to-dos')}</p>
          )}
        </section>
      </div>
    </section>
  );
}
