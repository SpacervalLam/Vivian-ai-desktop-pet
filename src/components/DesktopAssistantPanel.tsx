import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { emit, listen } from '@tauri-apps/api/event';
import { useTranslation } from 'react-i18next';
import { Check, NotebookPen, Pencil, Trash2, X } from 'lucide-react';
import './DesktopAssistantPanel.css';

const showErrorToast = (error: unknown) => {
  void emit('toast:show', { message: error instanceof Error ? error.message : String(error), type: 'error', duration: 5000, key: Date.now() });
};

/** Notes live inside the phone. Launch shortcuts now belong to PhoneHomeScreen. */
export default function DesktopAssistantPanel(_props: { initialCharacter?: string; panel?: string } = {}) {
  const { i18n } = useTranslation();
  const label = (zh: string, ja: string, en: string) => i18n.language.startsWith('zh') ? zh : i18n.language.startsWith('ja') ? ja : en;
  const [note, setNote] = useState('');
  const [busy, setBusy] = useState(false);
  const [savedNotice, setSavedNotice] = useState(false);
  const busyRef = useRef(false);
  const savedTimerRef = useRef<number | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    void invoke('ensure_chat_interactive').catch(() => {});
    return () => {
      if (savedTimerRef.current !== null) window.clearTimeout(savedTimerRef.current);
      void invoke('ensure_chat_interactive').catch(() => {});
    };
  }, []);

  const saveNote = () => {
    if (busyRef.current || !note.trim()) return;
    busyRef.current = true;
    setBusy(true);
    void invoke('user_quick_notes_save', { content: note.trim() })
      .then(() => {
        setNote('');
        setSavedNotice(true);
        if (savedTimerRef.current !== null) window.clearTimeout(savedTimerRef.current);
        savedTimerRef.current = window.setTimeout(() => setSavedNotice(false), 2200);
      })
      .catch(showErrorToast)
      .finally(() => {
        busyRef.current = false;
        setBusy(false);
      });
  };

  const loadForEdit = (content: string) => {
    setNote(content);
    textareaRef.current?.focus();
  };

  return <main data-panel="notes" className="desktop-assistant"><div className="assistant-scroll"><div className="assistant-page"><div className="assistant-body">
    <div className="assistant-intro"><NotebookPen size={19} /><div><h2>{label('留住此刻的想法', '今のひらめきを残そう', 'A little space for your thoughts')}</h2><p>{label('灵感、琐事，或一句想记住的话。', 'ひらめきも、日々の小さなことも。', 'Ideas, little things, and words to keep.')}</p></div></div>
    <section className="assistant-card assistant-editor">
      <textarea
        ref={textareaRef}
        aria-label={label('随手记', 'メモ', 'Note')}
        placeholder={label('想到什么就写下来，不用整理。（Ctrl+Enter 快捷保存）', '思いついたことをそのまま書いて。（Ctrl+Enterで保存）', 'Write it down as it comes. (Ctrl+Enter to save)')}
        value={note}
        maxLength={10_000}
        onChange={e => setNote(e.target.value)}
        onKeyDown={e => {
          if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') {
            e.preventDefault();
            saveNote();
          }
        }}
      />
      <div className="assistant-editor-footer">
        <span className="assistant-count">
          {[...note].length}<b> / 10,000</b>
          {savedNotice && <em className="assistant-saved-hint" role="status">{label(' · 已保存', ' · 保存済み', ' · Saved')}</em>}
        </span>
        <button type="button" className="assistant-primary" disabled={busy || !note.trim()} onClick={saveNote}>
          {label('保存', '保存', 'Save')}
        </button>
      </div>
    </section>
    <section className="assistant-card assistant-notes-archive">
      <p className="assistant-card-title">{label('已记录', '保存したメモ', 'Saved notes')}</p>
      <UserQuickNotes onEdit={loadForEdit} />
    </section>
  </div></div></div></main>;
}

function UserQuickNotes({ onEdit }: { onEdit: (content: string) => void }) {
  const { i18n } = useTranslation();
  const label = (zh: string, ja: string, en: string) => i18n.language.startsWith('zh') ? zh : i18n.language.startsWith('ja') ? ja : en;
  const [notes, setNotes] = useState<Array<{ id: string; title: string; content: string; created_at: number }>>([]);
  const [busy, setBusy] = useState(false);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  useEffect(() => {
    let active = true, revision = 0;
    let cleanup: (() => void) | undefined;
    const update = () => {
      const request = ++revision;
      void invoke<typeof notes>('user_quick_notes_list')
        .then(next => { if (active && request === revision) setNotes(next); }).catch(e => { if (active && request === revision) showErrorToast(e); });
    };
    void listen('user_quick_notes:changed', update).then(unlisten => { if (active) { cleanup = unlisten; update(); } else unlisten(); }).catch(e => { if (active) showErrorToast(e); });
    return () => { active = false; cleanup?.(); };
  }, []);
  return <div className="assistant-notes-list">
    {!notes.length && <p className="assistant-muted">{label('暂无随手记', 'メモはまだありません', 'No notes yet')}</p>}
    {notes.map(note => <details className="assistant-details" key={note.id}>
      <summary>{note.title}</summary>
      <p style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>{note.content}</p>
      <div className="assistant-note-actions">
        <button
          type="button"
          className="assistant-icon-button"
          aria-label={label('编辑随手记', 'メモを編集', 'Edit note')}
          title={label('填入编辑框', '編集欄に読み込む', 'Load into editor')}
          disabled={busy}
          onClick={() => onEdit(note.content)}
        >
          <Pencil size={15} />
        </button>
        {confirmDeleteId === note.id ? (
          <>
            <button
              type="button"
              className="assistant-icon-button is-danger"
              aria-label={label('确认删除', '削除を確定', 'Confirm delete')}
              disabled={busy}
              onClick={() => {
                setBusy(true);
                void invoke('user_quick_notes_delete', { id: note.id })
                  .then(() => {
                    setNotes(previous => previous.filter(item => item.id !== note.id));
                    setConfirmDeleteId(null);
                  })
                  .catch(showErrorToast)
                  .finally(() => setBusy(false));
              }}
            >
              <Check size={15} />
            </button>
            <button
              type="button"
              className="assistant-icon-button"
              aria-label={label('取消删除', '削除をキャンセル', 'Cancel delete')}
              disabled={busy}
              onClick={() => setConfirmDeleteId(null)}
            >
              <X size={15} />
            </button>
          </>
        ) : (
          <button
            type="button"
            className="assistant-icon-button"
            aria-label={label('删除随手记', 'メモを削除', 'Delete note')}
            disabled={busy}
            onClick={() => setConfirmDeleteId(note.id)}
          >
            <Trash2 size={15} />
          </button>
        )}
      </div>
    </details>)}
  </div>;
}
