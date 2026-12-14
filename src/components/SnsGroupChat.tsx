import { optionalAssetSource } from '../utils/optionalResources';
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { open } from '@tauri-apps/plugin-dialog';
import { useTranslation } from 'react-i18next';
import { ArrowDown, ArrowUp, ChevronLeft, ImagePlus, MoreHorizontal, Smile, X } from 'lucide-react';
import type { SnsGroup, SnsPerson } from './SnsManager';
import { renderChatMarkdown } from './chat/chatMarkdown';
import './Sns.css';

const SNS_QUICK_EMOJIS = ['😊', '😂', '🥰', '👍', '🎉', '🤔', '😅', '❤️', '✨', '🙏', '🔥', '😮'];

interface Message { id: string; speaker: string; role: string; content: string; timestamp: number; metadata: Record<string, unknown> }
interface Stream { speaker: string; text: string }

function SharedImage({ path, onOpen }: { path: string; onOpen?: (src: string) => void }) {
  const [src, setSrc] = useState('');
  useEffect(() => {
    let disposed = false;
    void invoke<string | null>('get_image_data_url', { imagePath: path })
      .then(next => { if (!disposed) setSrc(next || ''); })
      .catch(() => {});
    return () => { disposed = true; };
  }, [path]);
  return src ? (
    <button type="button" className="sns-shared-img-btn" onClick={() => onOpen?.(src)}>
      <img src={src} alt="Shared image" />
    </button>
  ) : <span>📷</span>;
}

export default function SnsGroupChat({ group, people, onClose, onSettings, onOpenImage }: { group: SnsGroup; people: SnsPerson[]; onClose: () => void; onSettings: () => void; onOpenImage?: (src: string) => void }) {
  const { t } = useTranslation();
  const [messages, setMessages] = useState<Message[]>([]);
  const [streams, setStreams] = useState<Record<string, Stream>>({});
  const [input, setInput] = useState('');
  const [image, setImage] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [more, setMore] = useState(false);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [showScrollBottom, setShowScrollBottom] = useState(false);
  const [emojiOpen, setEmojiOpen] = useState(false);
  const [composerHeight, setComposerHeight] = useState(76);
  const channel = `wechat_group:${group.id}`;
  const list = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const composerRef = useRef<HTMLDivElement>(null);
  const alive = useRef(true);
  const nearBottom = useRef(true);
  const first = useRef<string | null>(null);

  useLayoutEffect(() => {
    const el = inputRef.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${Math.min(96, Math.max(36, el.scrollHeight))}px`;
  }, [input]);

  useEffect(() => {
    const el = composerRef.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(() => {
      setComposerHeight(Math.ceil(el.getBoundingClientRect().height) + 18);
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const refresh = useCallback(async () => {
    const rows = await invoke<Message[]>('sns_group_history', { id: group.id, limit: 81 });
    if (!alive.current) return;
    setMore(previous => first.current ? previous : rows.length > 80);
    const page = rows.slice(-80);
    if (!first.current) first.current = page[0]?.id ?? null;
    setMessages(previous => [...new Map([...previous, ...page].map(m => [m.id, m])).values()].sort((a, b) => a.timestamp - b.timestamp));
  }, [group.id]);

  useEffect(() => {
    alive.current = true;
    let stopped = false;
    const cleanup: UnlistenFn[] = [];
    void (async () => {
      try {
        for (const name of ['chat:start', 'chat:chunk', 'chat:done', 'chat:error', 'chat:cancelled']) {
          const unlisten = await listen<{ channel?: string; stream_id?: string; character_id?: string; text?: string; error?: string }>(name, event => {
            const p = event.payload;
            if (stopped || p.channel !== channel || !p.stream_id) return;
            const id = p.stream_id;
            if (name === 'chat:start') setStreams(previous => ({ ...previous, [id]: { speaker: p.character_id || '', text: '' } }));
            else if (name === 'chat:chunk') setStreams(previous => ({ ...previous, [id]: { speaker: p.character_id || previous[id]?.speaker || '', text: (previous[id]?.text || '') + (p.text || '') } }));
            else {
              if (p.error) setError(p.error);
              void refresh().catch(e => setError(String(e))).finally(() => {
                if (alive.current) setStreams(previous => { const next = { ...previous }; delete next[id]; return next; });
              });
            }
          });
          if (stopped) unlisten(); else cleanup.push(unlisten);
        }
        const unlisten = await listen<{ deleted_group?: string; group_id?: string }>('sns:changed', event => {
          if (event.payload.deleted_group === group.id) onClose();
          else if (event.payload.group_id === group.id) void refresh().catch(e => setError(String(e)));
        });
        if (stopped) unlisten(); else cleanup.push(unlisten);
        await refresh();
      } catch (e) { if (!stopped) setError(String(e)); }
    })();
    return () => { stopped = true; alive.current = false; cleanup.forEach(fn => fn()); };
  }, [channel, group.id, onClose, refresh]);

  useEffect(() => {
    if (nearBottom.current) list.current?.scrollTo({ top: list.current.scrollHeight, behavior: 'auto' });
  }, [messages, streams]);

  const send = async () => {
    if (busy || (!input.trim() && !image)) return;
    const message = input.trim();
    const attachment = image;
    setInput('');
    setImage(null);
    setBusy(true);
    setError('');
    nearBottom.current = true;
    try {
      await invoke('sns_send_group_message', { id: group.id, message, requestId: crypto.randomUUID(), imagePath: attachment });
      await refresh();
    } catch (e) {
      if (alive.current) {
        setError(String(e));
        setInput(previous => previous || message);
        setImage(previous => previous || attachment);
      }
    } finally {
      if (alive.current) setBusy(false);
    }
  };

  const older = async () => {
    if (!messages[0] || loadingOlder) return;
    setLoadingOlder(true);
    nearBottom.current = false;
    const height = list.current?.scrollHeight || 0;
    const top = list.current?.scrollTop || 0;
    try {
      const rows = await invoke<Message[]>('sns_group_history', { id: group.id, before: messages[0].id, limit: 81 });
      if (!alive.current) return;
      setMore(rows.length > 80);
      setMessages(previous => [...rows.slice(-80), ...previous]);
      requestAnimationFrame(() => { if (list.current) list.current.scrollTop = top + list.current.scrollHeight - height; });
    } catch (e) { setError(String(e)); }
    finally { if (alive.current) setLoadingOlder(false); }
  };

  const chooseImage = async () => {
    try {
      const path = await open({ multiple: false, filters: [{ name: t('chat.image_filter'), extensions: ['png', 'jpg', 'jpeg', 'webp', 'gif', 'bmp'] }] });
      if (typeof path === 'string') setImage(path);
    } catch (e) { setError(String(e)); }
  };

  const allItems: Array<{ msg: Message; streaming: boolean }> = [
    ...messages.map(msg => ({ msg, streaming: false })),
    ...Object.entries(streams).map(([id, stream]) => ({
      msg: { id, speaker: stream.speaker, role: 'assistant', content: stream.text, timestamp: Date.now() / 1000, metadata: {} },
      streaming: true,
    })),
  ];

  const canSend = !busy && (!!input.trim() || !!image) && group.members.length > 0;

  return (
    <section className="sns-page" aria-label={group.name}>
      <header className="chat-app-navigation sns-glass-header">
        <button type="button" className="ios-glass-orb" onClick={onClose} aria-label={t('chat.sns_back')} title={t('chat.sns_back')}>
          <ChevronLeft size={22} strokeWidth={2.2} />
        </button>
        <div className="ios-glass-pill ios-glass-title-pill sns-header-pill">
          <div className="ios-glass-title-copy">
            <strong>{group.name}</strong>
            <small>{t('chat.sns_group_members_count', { count: group.members.length + 1 })}</small>
          </div>
        </div>
        <button type="button" className="ios-glass-orb" aria-label={t('chat.sns_group_info')} title={t('chat.sns_group_info')} onClick={onSettings}>
          <MoreHorizontal size={20} strokeWidth={2.1} />
        </button>
      </header>

      <div
        className="sns-transcript vivian-scroll"
        ref={list}
        style={{ paddingBottom: composerHeight }}
        onScroll={() => {
          const el = list.current;
          if (!el) return;
          const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
          nearBottom.current = dist < 90;
          setShowScrollBottom(dist > 180);
        }}
      >
        {more && (
          <div style={{ display: 'flex', justifyContent: 'center', marginBottom: 10 }}>
            <button type="button" className="sns-older-btn" onClick={() => void older()} disabled={loadingOlder}>
              {t('chat.sns_older')}
            </button>
          </div>
        )}
        {allItems.map(({ msg: message, streaming }, idx) => {
          const prev = idx > 0 ? allItems[idx - 1].msg : null;
          const next = idx < allItems.length - 1 ? allItems[idx + 1].msg : null;
          const samePrev = !!prev && prev.role === message.role && prev.speaker === message.speaker && (message.timestamp - prev.timestamp) < 300;
          const sameNext = !!next && next.role === message.role && next.speaker === message.speaker && (next.timestamp - message.timestamp) < 300;
          const person = people.find(p => p.id === message.speaker);
          const user = message.role === 'user';
          const name = user ? t('chat.sns_you') : String(message.metadata.speaker_name || person?.name || message.speaker);
          const avatar = String(message.metadata.speaker_avatar || person?.avatar || (person ? `/icons/${person.id}.webp` : '/favicon.ico'));
          return (
            <article className={`sns-message${user ? ' user' : ''}${sameNext ? ' is-grouped' : ''}`} key={message.id}>
              {!user && (
                sameNext ? <span className="sns-avatar-spacer" /> : (
                  <img
                    className="sns-speaker-avatar"
                    src={optionalAssetSource(avatar) ?? '/favicon.ico'}
                    alt=""
                    onError={e => { e.currentTarget.src = '/favicon.ico'; }}
                  />
                )
              )}
              <div>
                {!samePrev && (
                  <small>
                    {!user && `${name} · `}
                    {new Date(message.timestamp * 1000).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}
                    {!user && !person ? ` · ${t('chat.sns_historical_contact')}` : ''}
                  </small>
                )}
                <div className="sns-bubble">
                  {typeof message.metadata.image_path === 'string' && <SharedImage path={message.metadata.image_path} onOpen={onOpenImage} />}
                  {message.content && message.content !== '📷 [图片]' && (
                    <div className="sns-bubble-md">{renderChatMarkdown(message.content)}</div>
                  )}
                  {streaming && !message.content ? t('chat.typing') : ''}
                </div>
              </div>
            </article>
          );
        })}
        {!messages.length && !Object.keys(streams).length && <p className="sns-hint" style={{ textAlign: 'center', marginTop: 48 }}>{t('chat.sns_start_group')}</p>}
      </div>

      {error && <p className="sns-error" role="alert">{error}</p>}

      <div className="sns-input" ref={composerRef}>
        {showScrollBottom && (
          <div style={{ display: 'flex', justifyContent: 'flex-end', marginBottom: 8 }}>
            <button
              type="button"
              className="chat-scroll-bottom-pill"
              style={{ margin: 0, pointerEvents: 'auto' }}
              onClick={() => {
                nearBottom.current = true;
                setShowScrollBottom(false);
                list.current?.scrollTo({ top: list.current.scrollHeight, behavior: 'smooth' });
              }}
              aria-label={t('chat.btn_back')}
            >
              <ArrowDown size={14} strokeWidth={2.3} style={{ color: 'var(--wx-accent)' }} />
            </button>
          </div>
        )}
        {emojiOpen && (
          <div className="sns-emoji-bar" role="toolbar" aria-label={t('chat.emoji_panel', { defaultValue: '常用表情' })}>
            {SNS_QUICK_EMOJIS.map((emoji) => (
              <button
                key={emoji}
                type="button"
                className="sns-emoji-item"
                onClick={() => {
                  setInput((prev) => prev + emoji);
                  setEmojiOpen(false);
                  inputRef.current?.focus();
                }}
              >
                {emoji}
              </button>
            ))}
          </div>
        )}
        <div className="sns-input-row">
          <button type="button" className="ios-glass-orb sns-attach-orb" title={t('chat.send_image_entry')} aria-label={t('chat.send_image_entry')} onClick={() => void chooseImage()} disabled={busy}>
            <ImagePlus size={19} strokeWidth={1.9} />
          </button>
          <button
            type="button"
            className="ios-glass-orb sns-attach-orb"
            title={t('chat.emoji_panel', { defaultValue: '常用表情' })}
            aria-label={t('chat.emoji_panel', { defaultValue: '常用表情' })}
            aria-expanded={emojiOpen}
            onClick={() => setEmojiOpen((v) => !v)}
            disabled={busy}
          >
            <Smile size={19} strokeWidth={1.9} />
          </button>
          <div className="ios-glass-pill sns-composer-pill">
            {image && (
              <div className="sns-image-draft">
                <span>📷 {image.split(/[\\/]/).pop()}</span>
                <button type="button" onClick={() => setImage(null)} aria-label={t('chat.remove_item')}><X size={14} /></button>
              </div>
            )}
            <div className="sns-composer-pill-inner">
              <textarea
                ref={inputRef}
                rows={1}
                value={input}
                onChange={e => setInput(e.target.value)}
                placeholder={t('chat.sns_group_placeholder')}
                onKeyDown={e => {
                  if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
                    e.preventDefault();
                    void send();
                  }
                }}
              />
              <button
                type="button"
                className="chat-send-btn sns-send-circle"
                aria-label={t('chat.sns_send')}
                title={t('chat.sns_send')}
                onClick={() => void send()}
                disabled={!canSend}
              >
                <ArrowUp size={18} strokeWidth={2.5} />
              </button>
            </div>
          </div>
        </div>
      </div>
    </section>
  );
}
