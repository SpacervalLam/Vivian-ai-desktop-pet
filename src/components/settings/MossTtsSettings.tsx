import { useEffect, useId, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import { TextField, inputStyle } from './SettingsFields';

export interface MossTtsFields {
  moss_key?: string | null;
  moss_endpoint?: string | null;
  moss_voice?: string | null;
  moss_model?: string | null;
}
type Voice = { id: string; name: string; language: string };
type Action = 'public' | 'private' | 'test' | 'preview';
const labels = {
  zh: ['API 地址', '模型', '音色 ID', '公开音色', '私有音色', '搜索名称或 ID', '试听文本', '测试连接', '试听', '停止', '使用 MOSS Live 的密钥和音色', '连接成功，已收到音频', '没有可用音色', '测试连接会合成短句，试听会合成并播放当前文本，均可能产生用量。', '你好，很高兴见到你。', '选择音色', '正在请求…'],
  en: ['API endpoint', 'Model', 'Voice ID', 'Public voices', 'Private voices', 'Search name or ID', 'Preview text', 'Test connection', 'Preview', 'Stop', 'Copy MOSS Live key and voice', 'Audio received successfully', 'No voices available', 'Testing synthesizes a short phrase. Preview synthesizes and plays the text. Both may incur charges.', 'Hello, nice to meet you.', 'Select voice', 'Working…'],
  ja: ['API アドレス', 'モデル', '音声 ID', '公開音声', '非公開音声', '名前または ID で検索', '試聴テキスト', '接続テスト', '試聴', '停止', 'MOSS Live のキーと音声をコピー', '音声を受信しました', '利用可能な音声がありません', '接続テストと試聴で音声を生成するため、料金が発生する場合があります。', 'こんにちは、お会いできて嬉しいです。', '音声を選択', '処理中…'],
};

export default function MossTtsSettings({ config, change, characterId, liveKey, liveVoice }: {
  config: MossTtsFields; change: (patch: MossTtsFields) => void;
  characterId: string; liveKey: string; liveVoice: string;
}) {
  const { i18n } = useTranslation();
  const l = labels[i18n.language.startsWith('ja') ? 'ja' : i18n.language.startsWith('en') ? 'en' : 'zh'];
  const [sample, setSample] = useState(l[14]);
  const [voices, setVoices] = useState<Voice[]>([]);
  const [query, setQuery] = useState('');
  const [busy, setBusy] = useState<Action | null>(null);
  const [status, setStatus] = useState('');
  const [error, setError] = useState('');
  const version = useRef(0);
  const preview = useRef(false);
  const modelList = useId();
  const endpoint = config.moss_endpoint ?? 'https://api.moss.cn/v1';
  const model = config.moss_model ?? 'moss-tts-1.5-flash';
  const voice = config.moss_voice ?? '';
  const ready = !!(characterId && config.moss_key?.trim() && endpoint.trim());
  const stop = () => invoke('stop_speaking', { characterId }).catch(() => {});
  useEffect(() => () => {
    version.current++;
    if (preview.current) void stop();
  }, [characterId]);
  useEffect(() => { setVoices([]); setQuery(''); }, [endpoint, config.moss_key]);
  useEffect(() => {
    version.current++; setStatus(''); setError('');
  }, [endpoint, config.moss_key, voice, model, sample]);

  async function run(action: Action) {
    if (busy) return;
    const id = ++version.current;
    setBusy(action); setError(''); setStatus('');
    preview.current = action === 'preview';
    const list = action === 'private' || action === 'public';
    if (list) { setVoices([]); setQuery(''); }
    try {
      const rows = await invoke<Voice[]>('moss_tts_action', {
        characterId, action, config, text: preview.current ? sample : undefined,
      });
      if (id !== version.current) return;
      if (list) {
        setVoices(rows);
        setStatus(rows.length ? l[action === 'private' ? 4 : 3] + ' · ' + rows.length : l[12]);
      } else if (action === 'test') setStatus(l[11]);
    } catch (e) {
      if (id === version.current) setError(String(e));
    } finally {
      preview.current = false;
      setBusy(null);
    }
  }
  const button = { ...inputStyle, cursor: 'pointer', width: 'auto' };
  const matches = voices.filter(v => [v.name, v.id, v.language].join(' ').toLowerCase().includes(query.trim().toLowerCase()));
  return <div>
    <TextField label={l[0]} value={endpoint} onChange={moss_endpoint => change({ moss_endpoint })} />
    <TextField label="MOSS TTS API Key" type="password" value={config.moss_key ?? ''} onChange={moss_key => change({ moss_key })} />
    {liveKey && <button type="button" style={{ ...button, marginBottom: 14 }}
      onClick={() => change({ moss_key: liveKey, moss_voice: liveVoice || voice })}>{l[10]}</button>}
    <TextField label={l[1]} value={model} list={modelList} onChange={moss_model => change({ moss_model })} />
    <datalist id={modelList}>
      {['moss-tts-1.5-flash','moss-tts-2.0-flash-preview','moss-tts-2.0-pro-preview'].map(m => <option key={m} value={m} />)}
    </datalist>
    <TextField label={l[2]} value={voice} onChange={moss_voice => change({ moss_voice })} />
    <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap', marginBottom: 12 }}>
      <button type="button" style={button} disabled={!ready || !!busy} onClick={() => void run('public')}>{l[3]}</button>
      <button type="button" style={button} disabled={!ready || !!busy} onClick={() => void run('private')}>{l[4]}</button>
    </div>
    {!!voices.length && <>
      <TextField label={l[5]} value={query} onChange={setQuery} />
      <select aria-label={l[15]} style={{ ...inputStyle, marginBottom: 14 }} value={matches.some(v => v.id === voice) ? voice : ''}
        onChange={e => change({ moss_voice: e.target.value })}>
        <option value="" disabled>{matches.length ? l[15] : l[12]}</option>
        {matches.map(v => <option key={v.id} value={v.id}>{v.name} {v.language} · {v.id}</option>)}
      </select>
    </>}
    <TextField label={l[6]} value={sample} onChange={v => setSample(v.slice(0, 300))} />
    <div style={{ display: 'flex', gap: 8 }}>
      <button type="button" style={button} disabled={!ready || !voice.trim() || !model.trim() || !!busy} onClick={() => void run('test')}>{l[7]}</button>
      {busy === 'preview' ? <button type="button" style={button} onClick={() => { version.current++; void stop(); }}>{l[9]}</button>
        : <button type="button" style={button} disabled={!ready || !voice.trim() || !model.trim() || !sample.trim() || !!busy} onClick={() => void run('preview')}>{l[8]}</button>}
    </div>
    <p style={{ fontSize: 12, color: 'var(--panel-text-secondary)' }}>{l[13]}</p>
    <p role={error ? 'alert' : 'status'} style={{ fontSize: 13 }}>{busy ? l[16] : error || status}</p>
  </div>;
}
