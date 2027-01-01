import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useTranslation } from 'react-i18next';
import { openWorkSession } from '../utils/workSessionWindow';
import '../styles/desktopGlass.css';
import '../styles/realtimeWork.css';

interface WorkItem {
  session_id: string;
  title: string;
  stage: string | null;
  running: boolean;
  resumable: boolean;
  steps: number;
  revision: number;
}

interface Props {
  characterId: string;
  callId: string;
  transcript: string;
}

export default function RealtimeWorkPanel({ characterId, callId, transcript }: Props) {
  const { t } = useTranslation();
  const [items, setItems] = useState<WorkItem[]>([]);
  const [selected, setSelected] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [draft, setDraft] = useState<{ id: string; revision: number; text: string } | null>(null);
  const [sent, setSent] = useState('');
  const request = useRef(0);
  const pending = useRef(false);
  const refresh = useCallback(async (force = false) => {
    if (!force && (pending.current || document.hidden)) return;
    const id = ++request.current;
    pending.current = true;
    try {
      const rows = await invoke<WorkItem[]>('realtime_work_items', { characterId, callId });
      if (request.current !== id) return;
      setItems(rows);
      // Reordering must never silently retarget a visible action.
      setSelected((prev) => !rows.length ? '' : prev || rows[0].session_id);
    } catch {
      if (request.current === id) setItems([]);
    } finally {
      if (request.current === id) pending.current = false;
    }
  }, [characterId, callId]);

  useEffect(() => {
    let timer: number | undefined;
    let closed = false;
    const schedule = () => {
      if (closed || timer !== undefined) return;
      timer = window.setTimeout(() => { timer = undefined; void refresh(); }, 180);
    };
    const listeners = ['coding:question', 'coding:question_resolved', 'coding:job', 'coding:done']
      .map((name) => listen(name, schedule).catch(() => undefined));
    document.addEventListener('visibilitychange', schedule);
    const poll = window.setInterval(() => void refresh(), 6000);
    void refresh(true);
    return () => {
      closed = true;
      request.current++;
      document.removeEventListener('visibilitychange', schedule);
      window.clearTimeout(timer);
      window.clearInterval(poll);
      for (const listener of listeners) void listener.then((off) => off?.());
    };
  }, [refresh]);

  const item = items.find((row) => row.session_id === selected);
  async function act(action: 'open' | 'stop' | 'resume' | 'steer') {
    if (!item || busy) return;
    if (action === 'steer' && (!draft || draft.id !== item.session_id || !draft.text.trim())) return;
    setBusy(true);
    setError('');
    setSent('');
    try {
      if (action === 'open') await openWorkSession(item.session_id);
      else {
        await invoke('control_realtime_work', {
          characterId, callId, sessionId: item.session_id, action,
          revision: item.revision, message: action === 'steer' ? draft?.text.trim() : undefined,
        });
        if (action === 'steer') setSent(item.session_id);
        setDraft(null);
      }
    } catch (err) {
      setError(String(err));
    } finally {
      await refresh(true);
      setBusy(false);
    }
  }

  if (!items.length) return null;
  const title = (row: WorkItem) => row.title || t('realtime.work') + ' · ' + row.session_id.slice(0, 6);
  const state = item?.stage === 'answer' ? 'answer' : item?.running ? 'running'
    : item?.stage === 'blocked' ? 'blocked' : item?.resumable ? 'paused' : 'queued';
  return (
    <section className="vivian-glass call-work" aria-label={t('realtime.work')} aria-busy={busy}>
      <div className="call-work-meta">
        <span>{t('realtime.work')}</span>
        {item && <span>{t(`realtime.${state}`)} · {t('realtime.steps', { count: item.steps })}</span>}
      </div>
      {items.length > 1 || !item ? (
        <select aria-label={t('realtime.pick')} disabled={busy} value={item ? selected : ''}
          onChange={(e) => { setSelected(e.target.value); setError(''); setDraft(null); setSent(''); }}>
          {!item && <option disabled value="">{t('realtime.pick')}</option>}
          {items.map((row) => <option key={row.session_id} value={row.session_id}>{title(row)}</option>)}
        </select>
      ) : <strong title={title(item)}>{title(item)}</strong>}
      {item && draft?.id === selected && item.running && item.stage !== 'answer' ? <>
        <textarea autoFocus maxLength={2000} rows={3} aria-label={t('realtime.steer')} disabled={busy}
          value={draft.text} placeholder={t('realtime.instruction')}
          onChange={(event) => setDraft({ ...draft, text: event.target.value })} />
        {draft.revision !== item.revision && <span role="status">{t('realtime.changed')}</span>}
        <div className="call-work-actions">
          <button disabled={busy} onClick={() => setDraft(null)}>{t('realtime.discard')}</button>
          <button disabled={busy || !draft.text.trim() || draft.text.length > 2000} onClick={() => void act('steer')}>
            {t('realtime.send')}
          </button>
        </div>
      </> : item && <div className="call-work-actions">
        <button disabled={busy} onClick={() => void act('open')}>
          {t(item.stage === 'answer' ? 'realtime.reply' : 'realtime.view')}
        </button>
        {item.running && item.stage !== 'answer' && <button disabled={busy} onClick={() => {
          setError('');
          setSent('');
          setDraft({ id: selected, revision: item.revision, text: transcript.trim() });
        }}>{t('realtime.steer')}</button>}
        {item.running && <button disabled={busy} title={t('realtime.stop_hint')} onClick={() => void act('stop')}>
          {t('realtime.stop')}
        </button>}
        {item.resumable && <button disabled={busy} onClick={() => void act('resume')}>{t('realtime.resume')}</button>}
      </div>}
      {sent === selected && <span role="status">{t('realtime.sent')}</span>}
      {error && <div role="alert">{error}</div>}
    </section>
  );
}
