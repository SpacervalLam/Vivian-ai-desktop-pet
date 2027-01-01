import { useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { invoke } from '@tauri-apps/api/core';
import { MonitorUp, RefreshCw } from 'lucide-react';
import { encodeVp8, pixels } from './mossVideo';
import '../styles/desktopGlass.css';
import '../styles/realtimeWork.css';
import '../styles/realtimeScreen.css';

type Target = { id: number; pid: number; title: string };
type Proposal = {
  id: string; serial: number; executing: boolean;
  args: { action: 'move' | 'click' | 'key'; key?: string; x: number; y: number; target: string };
};
type Status = { side: number; fps: number; bitrate: number; active: boolean; drive: boolean; ready: boolean; pending: Proposal | null };
type Props = { characterId: string; callId: string; onExpand: (value: boolean) => void };

export default function RealtimeScreenPanel({ characterId, callId, onExpand }: Props) {
  const { i18n } = useTranslation();
  const lang = i18n?.language ?? 'zh';
  const tr = useCallback((zh: string, en: string, ja: string) =>
    lang.startsWith('ja') ? ja : lang.startsWith('en') ? en : zh, [lang]);
  const [open, setOpen] = useState(false);
  const [windows, setWindows] = useState<Target[]>([]);
  const [choice, select] = useState('');
  const [source, start] = useState<Target | 'desktop' | null>(null);
  const [status, update] = useState<Status>();
  const [busy, setBusy] = useState(false);
  const [notice, show] = useState('');
  const [error, fail] = useState('');
  const token = useRef('');
  const revision = useRef(0);
  const canvas = useRef<HTMLCanvasElement>(null);
  const panel = useRef<HTMLElement>(null);
  const command = useCallback(<T,>(action: string, extra: Record<string, unknown> = {}) =>
    invoke<T>('moss_screen_control', { characterId, callId, input: { action, share: token.current, ...extra } }),
  [characterId, callId]);

  async function refresh() {
    select(''); fail(''); setBusy(true); setWindows([]);
    try { setWindows(await command<Target[]>('windows')); }
    catch (e) { fail(String(e)); }
    finally { setBusy(false); }
  }

  useEffect(() => {
    if (!source) return;
    let disposed = false;
    let timer: number | undefined;
    let share = '';
    const began = performance.now();
    const stop = () => {
      if (disposed) return;
      disposed = true;
      window.clearTimeout(timer);
      token.current = '';
      if (share) void command('stop', { share }).catch(() => {});
    };
    const hide = () => {
      if (document.hidden) { stop(); start(null); setBusy(false); }
    };
    const tick = async () => {
      const before = performance.now();
      const version = revision.current;
      try {
        const next = await command<Status>('status', { share });
        if (disposed) return;
        if (!next.active && before - began > 8000) {
          throw Error(tr('视频协商超时', 'Video negotiation timed out', '映像接続がタイムアウトしました'));
        }
        if (next.side) {
          const capture = async (proposalId?: string) => pixels(await invoke<ArrayBuffer>('moss_screen_frame',
            { characterId, callId, share, proposalId }));
          const current = await capture();
          if (disposed) return;
          const encoded = await encodeVp8(current, next.fps, next.bitrate);
          if (disposed) return;
          await command('publish', { share, serial: current.serial, encoded });
          if (disposed) return;
          const c = canvas.current;
          if (version === revision.current && c && (!next.pending || c.dataset.frozen !== next.pending.id)) {
            let preview = current;
            if (next.pending) {
              try { preview = await capture(next.pending.id); }
              catch (err) {
                if (disposed) return;
                // A remote cancellation may arrive while the live frame is encoding.
                const check = await command<Status>('status', { share });
                if (disposed) return;
                if (check.pending?.id === next.pending.id) throw err;
                next.pending = null;
              }
            }
            if (disposed) return;
            if (revision.current !== version) {
              timer = window.setTimeout(tick, 500);
              return;
            }
            if (next.pending && next.pending.serial !== preview.serial) throw Error('Stale frame');
            c.width = preview.image.width;
            c.height = preview.image.height;
            c.parentElement!.style.width = 'min(100%, ' + (185 * c.width / c.height) + 'px)';
            c.getContext('2d')!.putImageData(preview.image, 0, 0);
            c.dataset.frozen = next.pending?.id ?? '';
          }
        }
        if (version === revision.current) update(next);
        timer = window.setTimeout(tick, Math.max(50, (next.side ? 1000 / (next.fps || 2) : 150) - (performance.now() - before)));
      } catch (e) {
        if (!disposed) { stop(); start(null); setBusy(false); fail(String(e)); }
      }
    };
    async function begin(target: Target | 'desktop') {
      try {
        if (!window.VideoEncoder || !window.VideoFrame ||
          !(await VideoEncoder.isConfigSupported({ codec: 'vp8', width: 640, height: 360 })).supported) {
          throw Error(tr('需要支持 VP8 编码的 WebView2', 'WebView2 with VP8 encoding required', 'VP8 対応の WebView2 が必要です'));
        }
        if (disposed) return;
        const result = await command<{ share: string }>(target === 'desktop' ? 'desktop' : 'window',
          target === 'desktop' ? {} : { target: { id: target.id, pid: target.pid } });
        share = result.share;
        if (disposed) { void command('stop', { share }).catch(() => {}); return; }
        token.current = share;
        void tick();
      } catch (e) {
        if (!disposed) { stop(); start(null); fail(String(e)); }
      }
    }
    document.addEventListener('visibilitychange', hide);
    void begin(source);
    return () => { document.removeEventListener('visibilitychange', hide); stop(); };
  }, [characterId, callId, command, source, tr]);

  const pending = status?.pending;
  useEffect(() => {
    if (open) panel.current?.scrollIntoView({ block: 'nearest' });
  }, [open, pending?.id, status?.active]);

  async function decide(action: 'drive' | 'approve' | 'reject') {
    const share = token.current;
    revision.current++;
    setBusy(true); fail(''); show('');
    try {
      const result = await command<{outcome: string} | null>(action,
        action === 'drive' ? { enabled: !status?.drive } : { id: pending?.id });
      if (token.current !== share) return;
      revision.current++;
      if (action === 'drive') update(prev => prev && ({ ...prev, drive: !status?.drive, ready: false, pending: null }));
      else update(prev => prev && ({ ...prev, pending: null }));
      if (result?.outcome === 'unverified') show(tr('未验证到变化，共驾已关闭', 'Unverified. Co-drive stopped.', '変化を確認できず、共同操作を停止しました'));
      if (result?.outcome === 'changed') show(tr('已发送，目标区域有变化', 'Sent. Target region changed.', '送信後に画面が変化しました'));
      if (result?.outcome === 'pointer') show(tr('虚拟光标已定位', 'Virtual pointer positioned', '仮想ポインターを移動しました'));
    } catch (e) { if (token.current === share) fail(String(e)); }
    finally { if (token.current === share) setBusy(false); }
  }

  const title = tr('共享屏幕', 'Share screen', '画面共有');
  const desktop = tr('所有显示器 · 只看', 'All displays · view only', '全画面 · 閲覧のみ');
  const chosen = choice === 'desktop' ? choice : windows.find(w => choice === w.pid + '/' + w.id);
  const action = pending?.args;
  const stop = () => {
    start(null); update(undefined); setBusy(false); setOpen(false); onExpand(false);
    select(''); show(''); fail(''); setWindows([]);
  };
  return <section className="vivian-glass call-work call-screen" ref={panel} aria-label={title}>
    {!open ? <button onClick={() => { setOpen(true); onExpand(true); void refresh(); }}>
      <MonitorUp size={16}/>{title}
    </button> : !source ? <>
      <div className="call-work-meta">
        <strong>MOSS Live · {title}</strong>
        <button aria-label={tr('刷新', 'Refresh', '更新')} disabled={busy} onClick={refresh}><RefreshCw size={14}/></button>
      </div>
      <select aria-label={title} disabled={busy} value={choice} onChange={e => select(e.target.value)}>
        <option value="">{tr('选择窗口或桌面', 'Select window or desktop', 'ウィンドウを選択')}</option>
        {windows.map(w => <option key={w.id} value={w.pid + '/' + w.id}>{w.title}</option>)}
        <option value="desktop">{desktop}</option>
      </select>
      <div role="status">{tr('画面将发给 MOSS，可能计费。请隐藏隐私内容。不开摄像头，不传系统声音。收起通话即停止共享。',
        'MOSS receives the picture. Charges may apply. Hide private content. No camera or system audio. Minimizing stops sharing.',
        '映像は MOSS に送信され、課金される場合があります。個人情報を隠してください。カメラ・システム音声なし。最小化で共有停止。')}</div>
      <div className="call-work-actions">
        <button onClick={stop}>{tr('取消', 'Cancel', 'キャンセル')}</button>
        <button disabled={!chosen || busy} onClick={() => {
          if (chosen) { update(undefined); fail(''); show(''); start(chosen); }
        }}>{tr('开始共享', 'Start sharing', '共有開始')}</button>
      </div>
    </> : <>
      <div className="call-work-meta">
        <strong>{status?.active ? tr('正在共享', 'Sharing', '共有中') : tr('正在连接', 'Connecting', '接続中')}</strong>
        <button className="screen-stop" onClick={stop}>{tr('停止共享', 'Stop sharing', '共有停止')}</button>
      </div>
      <strong>{source === 'desktop' ? desktop : source.title}</strong>
      <div className="screen-frame">
        <canvas ref={canvas} aria-label={tr('共享预览', 'Preview', 'プレビュー')}/>
        {action && <i style={{ left: action.x / 10 + '%', top: action.y / 10 + '%' }}/>}
      </div>
      {source !== 'desktop' && <>
        <button disabled={!status?.active || busy} aria-pressed={!!status?.drive} onClick={() => decide('drive')}>
          {status?.drive ? tr('关闭共驾', 'Disable co-drive', '共同操作をオフ') : tr('允许共驾 · 逐次确认', 'Co-drive · confirm each action', '共同操作 · 毎回確認')}
        </button>
        {status?.drive && !pending && <div role="status">{status.ready
          ? tr('说出要指向、点击的目标或按键。只向后台窗口发送。', 'Ask to point, click or press a key in the background window.', '背面のウィンドウへの操作を音声で指定してください。')
          : tr('等待 MOSS 确认共驾工具…', 'Waiting for MOSS to enable co-drive…', 'MOSS の共同操作の確認中…')}</div>}
      </>}
      {action && <div className="screen-approval">
        <div>{tr('确认快照', 'Frozen preview', '確認用画像')} · {action.action === 'click' ? tr('单击', 'Click', 'クリック') :
          action.action === 'move' ? tr('指向', 'Point', '指す') : tr('按键', 'Key', 'キー') + ' ' + action.key?.toUpperCase()}</div>
        <bdi>{action.target}</bdi>
        <div className="call-work-actions">
          <button disabled={busy || pending.executing} onClick={() => decide('reject')}>{tr('拒绝', 'Decline', '拒否')}</button>
          <button disabled={busy || pending.executing} onClick={() => decide('approve')}>{tr('仅执行一次', 'Allow once', '一度だけ許可')}</button>
        </div>
      </div>}
      {notice && <div role="status">{notice}</div>}
    </>}
    {error && <div role="alert">{error}</div>}
  </section>;
}
