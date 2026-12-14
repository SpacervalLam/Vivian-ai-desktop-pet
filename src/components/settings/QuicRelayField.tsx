import { useId } from 'react';
import { useTranslation } from 'react-i18next';
import { fieldStyle, inputStyle, labelStyle } from './SettingsFields';

import { invalidRelayLine } from './quicRelays';

export function QuicRelayField({ value, onChange }: {
  value: string;
  onChange: (value: string) => void;
}) {
  const { t } = useTranslation();
  const id = useId();
  const line = invalidRelayLine(value);
  return (
    <div className="settings-field" style={fieldStyle}>
      <label style={labelStyle} htmlFor={id}>{t('config.field_quic_tunnels')}</label>
      <textarea
        id={id} value={value} spellCheck={false} autoComplete="off"
        onChange={e => onChange(e.target.value)} rows={3} maxLength={65536}
        aria-describedby={id + '-hint'} aria-invalid={!!line}
        style={{ ...inputStyle, fontFamily: 'monospace', resize: 'vertical' }}
        placeholder={'tunnel+tls://relay.example:443/relay-a\ntunnel+udp://relay.example:8443/relay-b'}
      />
      <div id={id + '-hint'} style={{ fontSize: 12, lineHeight: 1.6 }}>
        {t('config.field_quic_tunnels_help')}
        {line && <div role="alert">{t('config.field_quic_tunnels_bad', { line })}</div>}
      </div>
    </div>
  );
}
