import { useEffect, useId, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useTranslation } from 'react-i18next';
import { Check, LoaderCircle, PlugZap } from 'lucide-react';
import { TextField } from './SettingsFields';

interface Props {
  get: (path: string, fallback: string) => string;
  setNested: (path: string, value: string) => void;
}

const endpoint = 'wss://api.moss.cn/v1/realtime';
const model = 'moss-live-1.1';
const voices = [
  ['default', ''],
  ['nuannuan', '6c3152b1-1d4f-4e49-ade3-09f447712fec'],
  ['mumu', '6cc93520-3207-4f7a-bca9-2d560b9c306b'],
] as const;

export default function MossLiveSettings({ get, setNested }: Props) {
  const { t } = useTranslation();
  const models = useId();
  const config = {
    endpoint: get('realtime_voice.moss.endpoint', endpoint),
    api_key: get('realtime_voice.moss.api_key', ''),
    model: get('realtime_voice.moss.model', model),
    voice: get('realtime_voice.moss.voice', ''),
  };
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<{ error?: string } | null>(null);
  const version = useRef(0);
  useEffect(() => {
    version.current++;
    setResult(null);
  }, [config.endpoint, config.api_key, config.model, config.voice]);
  const update = (field: keyof typeof config) => (value: string) => setNested('realtime_voice.moss.' + field, value);
  const ready = config.endpoint.trim() && config.model.trim() && config.api_key.trim();

  async function test() {
    if (!ready || busy) return;
    const started = version.current;
    setBusy(true);
    setResult(null);
    try {
      await invoke('test_moss_live_connection', { config });
      if (version.current === started) setResult({});
    } catch (err) {
      if (version.current === started) setResult({ error: String(err) || t('config.moss_failed') });
    } finally {
      setBusy(false);
    }
  }

  const button = {
    display: 'inline-flex', alignItems: 'center', justifyContent: 'center', gap: 6,
    font: 'inherit', fontSize: 12.5, borderRadius: 10, padding: '7px 12px',
    background: 'var(--panel-input-bg)', color: 'var(--panel-text)',
    border: '1px solid var(--panel-border)', cursor: 'pointer',
  };
  return (
    <>
      <TextField label={t('config.moss_endpoint')} value={config.endpoint} onChange={update('endpoint')}
        placeholder={endpoint} help={t('config.moss_endpoint_help')} />
      <TextField label="MOSS Live API Key" value={config.api_key} onChange={update('api_key')} type="password" />
      <TextField label={t('config.moss_model')} value={config.model} onChange={update('model')}
        list={models} placeholder={model} />
      <datalist id={models}>
        <option value={model} />
        <option value="moss-live-1.1-2026-12-03" />
        <option value="moss-live-1.0" />
      </datalist>
      <TextField label={t('config.moss_voice')} value={config.voice} onChange={update('voice')}
        placeholder={t('config.moss_voice_hint')} style={{ marginBottom: 8 }} />
      <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap', marginBottom: 18 }}>
        {voices.map(([name, id]) => (
          <button type="button" key={name} aria-pressed={config.voice === id}
            style={button} onClick={() => update('voice')(id)}>
            {config.voice === id && <Check size={13} />}
            {t('config.moss_' + name)}
          </button>
        ))}
      </div>
      <button type="button" disabled={!ready || busy} aria-busy={busy} onClick={() => void test()}
        style={{ ...button, padding: '9px 16px', opacity: !ready || busy ? 0.6 : 1, cursor: busy ? 'wait' : ready ? 'pointer' : 'not-allowed' }}>
        {busy ? <LoaderCircle size={15} /> : <PlugZap size={15} />}
        {t(busy ? 'config.moss_testing' : 'config.moss_test')}
      </button>
      <p style={{ fontSize: 12, lineHeight: 1.6, color: 'var(--panel-text-secondary)' }}>{t('config.moss_probe_hint')}</p>
      {result && <div role={result.error ? 'alert' : 'status'}
        style={{ fontSize: 13, lineHeight: 1.6, color: result.error ? 'var(--panel-danger, #db5746)' : 'var(--panel-text)' }}>
        {result.error || t('config.moss_success')}
      </div>}
    </>
  );
}
