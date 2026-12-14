import { CHARACTER_IDS, characterName } from '../characters';
import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { emit, emitTo, listen, type UnlistenFn } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { useTranslation } from 'react-i18next';
import { playCompanionTone } from '../utils/companionSound';
import { ReminderReceipts } from '../utils/reminderReceipts';
import './ReminderWindow.css';

interface Notice {
  id: string; task_id: string; character_id: string; content: string; delivery_id: string;
  scheduled_time: number; created_at: number; important: boolean;
}
export default function ReminderWindow() {
  const { i18n } = useTranslation();
  const zh = i18n.language.startsWith('zh'), ja = i18n.language.startsWith('ja');
  const words = zh ? ['日程提醒', '知道了', '5 分钟后提醒', '打开日程', '收起', '暂无待确认的提醒']
    : ja ? ['リマインダー', '確認した', '5分後に再通知', '予定を開く', '閉じる', '未確認のリマインダーはありません']
      : ['Reminders', 'Got it', 'Remind in 5 min', 'Open schedule', 'Hide', 'No reminders awaiting confirmation'];
  const loading = zh ? '正在加载提醒…' : ja ? 'リマインダーを読み込み中…' : 'Loading reminders…';
  const [notices, setNotices] = useState<Notice[] | null>(null);
  const [refreshError, setRefreshError] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState<string | null>(null);
  const [receipts] = useState(() => new ReminderReceipts());
  const generation = useRef(0);
  const alive = useRef(false);
  const refresh = useCallback(async () => {
    const request = ++generation.current;
    const current = () => alive.current && request === generation.current;
    try {
      const next = await invoke<Notice[]>('pending_reminder_notices');
      if (!current()) return;
      setNotices(next);
      setRefreshError('');
      const win = getCurrentWindow();
      await win.setAlwaysOnTop(next.some(n => n.important));
      if (!(await win.isVisible()) || await win.isMinimized()) return;
      // The surface accepting a card acknowledges transport, not reading.
      if (!current()) return;
      const shouldSound = await receipts.accept(next, deliveryIds =>
        invoke<string[]>('acknowledge_reminder_deliveries', { deliveryIds }));
      if (shouldSound && alive.current) {
        const sound = await invoke<boolean>('get_config', { key: 'companion.sound' });
        if (alive.current && sound !== false) playCompanionTone();
      }
    } catch (cause) {
      if (current()) setRefreshError(String(cause));
    }
  }, [receipts]);
  useEffect(() => {
    alive.current = true;
    let cancelled = false;
    const cleanup: UnlistenFn[] = [];
    const update = () => { if (!cancelled) void refresh(); };
    void (async () => {
      for (const name of ['reminder:deliver', 'reminder:changed', 'reminder:surface-shown']) {
        const unlisten = await listen(name, update);
        if (cancelled) unlisten(); else cleanup.push(unlisten);
      }
      update();
    })().catch(e => {
      if (!cancelled) {
        setError(String(e));
        update();
      }
    });
    return () => { cancelled = true; alive.current = false; ++generation.current; cleanup.forEach(unlisten => unlisten()); };
  }, [refresh]);
  const acknowledge = async (id: string, snooze: boolean) => {
    if (busy) return;
    setBusy(id); setError('');
    try {
      await invoke('acknowledge_reminder_notice', { noticeId: id, snooze });
      await refresh();
    } catch (e) { setError(String(e)); }
    finally { setBusy(null); }
  };
  return <main className="reminder-window">
    <header data-tauri-drag-region><strong data-tauri-drag-region>{words[0]}</strong><button onClick={() => void getCurrentWindow().close()}>{words[4]}</button></header>
    {error && <p role="alert">{error}</p>}
    {refreshError && <p role="alert">{refreshError}</p>}
    <section aria-live="polite">
      {notices === null && !refreshError && <p className="reminder-empty">{loading}</p>}
      {notices?.length === 0 && <p className="reminder-empty">{words[5]}</p>}
      {notices?.map(notice => <article key={notice.id}>
        <small>{characterName(notice.character_id)} · {new Date(notice.scheduled_time * 1000).toLocaleString(i18n.language)}</small>
        <p>{notice.content}</p>
        <footer>
          <button disabled={busy !== null} onClick={() => void acknowledge(notice.id, false)}>{words[1]}</button>
          <button disabled={busy !== null} onClick={() => void acknowledge(notice.id, true)}>{words[2]}</button>
        </footer>
      </article>)}
    </section>
    <button className="reminder-open" onClick={() => {
      const target = CHARACTER_IDS[0];
      const action = target ? emitTo(target, 'companion:open-scheduler') : emit('companion:open-scheduler');
      void action.catch(e => setError(String(e)));
    }}>{words[3]}</button>
  </main>;
}
