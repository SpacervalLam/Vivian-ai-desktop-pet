import type { ConfigValue } from './ModelSettings';
import { resolveProviderForm, type ProviderPreset } from './providerPresets';
import { NumberField, SliderField, ToggleField } from './SettingsFields';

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
  </>;
}
