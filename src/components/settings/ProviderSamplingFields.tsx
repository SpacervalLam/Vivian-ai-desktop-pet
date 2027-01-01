import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { ConfigValue } from './ModelSettings';
import { resolveProviderForm, type ProviderPreset } from './providerPresets';
import { NumberField, SliderField, ToggleField } from './SettingsFields';

type Support = 'supported' | 'unsupported' | 'unknown';
type CompatReport = {
  profile: { features: Record<string, Support>; sources: Record<string, string> };
};

type SamplingValues = {
  temperature: number;
  max_tokens: number;
  send_temperature: boolean;
  send_max_tokens: boolean;
};
type WorkModel = {
  provider_type: string;
  endpoint: string;
  model: string;
  api_key?: string;
  api_secret?: string;
  app_id?: string;
} & { [K in keyof SamplingValues]?: SamplingValues[K] | null };

interface Props {
  presets: ProviderPreset[];
  t: (key: string) => string;
  get: <T extends ConfigValue>(path: string, fallback: T) => T;
  target: { prefix: string; setNested: (path: string, value: ConfigValue) => void }
    | { work: WorkModel; patch: (patch: Partial<SamplingValues>) => void };
}

// One set of controls for main, task/tier, translation and work-model routes.
// A missing mapping inherits protocol defaults. A null path disables the field.
export default function ProviderSamplingFields({ presets, t, get, target }: Props) {
  const work = 'work' in target ? target.work : undefined;
  const prefix = 'prefix' in target ? target.prefix : 'ai';
  const isRoute = prefix !== 'ai';
  const provider = work?.provider_type ?? get(isRoute ? `${prefix}.provider_type` : 'ai.provider', 'openai');
  const endpoint = work?.endpoint ?? get(`${prefix}.endpoint`, '');
  const model = work?.model ?? get(`${prefix}.model`, '');
  const { sampling } = resolveProviderForm(presets, provider, endpoint, model);
  const read = <K extends keyof SamplingValues>(key: K, fallback: SamplingValues[K]): SamplingValues[K] => {
    if (work) return (work[key] ?? fallback) as SamplingValues[K];
    const inherited = get(`ai.${key}`, fallback) ?? fallback;
    return isRoute ? get(`${prefix}.${key}`, inherited) ?? inherited : inherited;
  };
  const change = <K extends keyof SamplingValues>(key: K, value: SamplingValues[K]) => {
    if ('work' in target) target.patch({ [key]: value });
    else target.setNested(`${prefix}.${key}`, value);
  };
  const sendTemp = read('send_temperature', !work);
  const sendTokens = read('send_max_tokens', true);
  return <>
    {sampling?.temperaturePath !== null && <>
      <ToggleField label={t('config.send_temperature')} value={sendTemp}
        onChange={v => change('send_temperature', v)} help={t('config.parameter_send_help')} />
      {sendTemp && <SliderField label={t('config.field_temperature')} value={read('temperature', 0.7)}
        onChange={v => change('temperature', v)} min={0} max={2} step={0.05} format={v => v.toFixed(2)}
        help={isRoute ? t('config.field_route_temperature_help') : undefined} />}
    </>}
    {sampling?.maxTokensPath !== null && <>
      <ToggleField label={t('config.send_max_tokens')} value={sendTokens}
        onChange={v => change('send_max_tokens', v)} help={t('config.parameter_send_help')} />
      {sendTokens && <NumberField label={t('config.field_max_tokens')} value={read('max_tokens', work ? 16384 : 2048)}
        onChange={v => change('max_tokens', v)} min={64} step={64}
        help={isRoute ? t('config.field_route_max_tokens_help') : undefined} />}
    </>}
    {provider !== 'jev' && endpoint.trim() && model.trim() && (
      <StructuredOutputToggle
        t={t}
        providerType={provider}
        endpoint={endpoint}
        model={model}
        apiKey={work?.api_key ?? get(isRoute ? `${prefix}.api_key` : 'ai.api_key', '')}
        apiSecret={work?.api_secret ?? get(isRoute ? `${prefix}.api_secret` : 'ai.api_secret', '')}
        appId={work?.app_id ?? get(isRoute ? `${prefix}.app_id` : 'ai.app_id', '')}
      />
    )}
  </>;
}

function StructuredOutputToggle({ t, providerType, endpoint, model, apiKey, apiSecret, appId }: {
  t: (key: string) => string;
  providerType: string;
  endpoint: string;
  model: string;
  apiKey: string;
  apiSecret: string;
  appId: string;
}) {
  const [report, setReport] = useState<CompatReport>();
  const [busy, setBusy] = useState(false);
  const reqId = useRef(0);
  const identity = JSON.stringify({ providerType, endpoint: endpoint.trim(), model: model.trim() });

  useEffect(() => {
    const id = ++reqId.current;
    setReport(undefined);
    const params = {
      provider_type: providerType,
      endpoint: endpoint.trim(),
      model: model.trim(),
      api_key: apiKey,
      api_secret: apiSecret,
      app_id: appId,
    };
    void invoke<CompatReport>('model_compatibility', { action: 'inspect', params })
      .then(data => { if (reqId.current === id) setReport(data); })
      .catch(() => { if (reqId.current === id) setReport(undefined); });
    return () => { ++reqId.current; };
  }, [identity, apiKey, apiSecret, appId]);

  const toggle = (next: boolean) => {
    if (busy || !report) return;
    const { features, sources } = report.profile;
    const overrides = Object.fromEntries(
      Object.entries(features).filter(([k]) => sources[k] === 'user'),
    ) as Record<string, Support>;
    overrides.structuredOutput = next ? 'supported' : 'unsupported';
    const id = ++reqId.current;
    setBusy(true);
    setReport({
      profile: {
        features: { ...features, structuredOutput: overrides.structuredOutput },
        sources: { ...sources, structuredOutput: 'user' },
      },
    });
    const params = {
      provider_type: providerType,
      endpoint: endpoint.trim(),
      model: model.trim(),
      api_key: apiKey,
      api_secret: apiSecret,
      app_id: appId,
    };
    void invoke<CompatReport>('model_compatibility', { action: 'override', params, overrides })
      .then(data => { if (reqId.current === id) setReport(data); })
      .catch(() => { if (reqId.current === id) setReport(report); })
      .finally(() => { if (reqId.current === id) setBusy(false); });
  };

  if (!report) return null;
  const enabled = report.profile.features.structuredOutput === 'supported';
  return (
    <ToggleField
      label={t('modelCompatibility.nativeJsonSchema')}
      value={enabled}
      onChange={toggle}
      help={t('modelCompatibility.nativeJsonSchemaHelp')}
    />
  );
}
