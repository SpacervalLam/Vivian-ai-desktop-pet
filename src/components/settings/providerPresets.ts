import bundled from '../../../src-tauri/plugins/llm-providers/providers.json' with { type: 'json' };

type SamplingPaths = { temperaturePath: string | null; maxTokensPath: string | null };

export function resolveProviderForm(presets: ProviderPreset[], type: string, endpoint: string, model: string) {
  const kind = type.trim();
  const url = endpoint.trim();
  const find = (protocol: string) => presets.find(row => url && presetMatches(row, protocol, url));
  const exact = find(kind);
  const alias = !exact && ['openai_responses','openai-responses','responses_api','responses-api'].includes(kind);
  const preset = exact ?? (alias ? find('openai') : undefined);
  const adapter = preset?.adapters?.find(a => a.endpoint === url &&
    (alias ? a.providerType === 'openai' && a.native?.codec === 'responses' : a.providerType === kind));
  const id = model.trim().toLowerCase();
  const profile = preset?.reasoningProfiles?.find(p => {
    if (!p.providerTypes.includes(kind)) return false;
    const pattern = p.modelPattern.toLowerCase();
    return pattern.endsWith('*') ? id.startsWith(pattern.slice(0, -1)) : id === pattern;
  });
  return { preset, adapter, sampling: profile?.sampling ?? adapter?.sampling };
}

// Credential inputs follow the active signing expression, including nested HMAC keys.
export function programCredential(rows: ProviderPreset[], type: string, endpoint: string, name: 'secret' | 'appId') {
  const program = resolveProviderForm(rows, type, endpoint, '').adapter?.native?.program;
  if (!program) return undefined;
  const reads = (value: unknown): boolean => {
    if (!value || typeof value !== 'object') return false;
    return ('$get' in value && value.$get === '/' + name) || Object.values(value).some(reads);
  };
  return reads(program.headers);
}

export interface ProviderAdapter {
  sampling?: SamplingPaths;
  providerType: string;
  endpoint: string;
  source: string;
  native?: {
    codec: 'responses' | 'anthropic' | 'gemini' | 'gemini_interactions' | 'doubao' | 'program';
    program?: Record<string, unknown>;
    path: string;
    streamPath?: string;
    revision?: string;
  };
  fields: {
    key: string;
    label: string;
    kind?: 'number' | 'integer' | 'boolean' | 'select' | 'strings';
    path?: string;
    min?: number;
    max?: number;
    options?: string[];
  }[];
}

export interface ProviderPreset {
  adapters?: ProviderAdapter[];
  reasoningProfiles?: { modelPattern: string; providerTypes: string[]; sampling?: SamplingPaths }[];
  /** 稳定标识，用作 provider_cache 的 key（不随 i18n 变化） */
  id: string;
  /** 服务商名 i18n key（内置预设用；插件预设可用 label 直接给名，二者至少其一） */
  labelKey?: string;
  /** 直接显示名（插件预设可用，无 i18n 键时使用；优先于 labelKey） */
  label?: string;
  providerType: string;
  endpoint: string;
  /** 选中预设时自动填充的默认模型（可缺省——如「自定义」卡片） */
  defaultModel?: string;
  /** 模型名输入建议列表（datalist 下拉建议，仍可自由输入） */
  mainModels?: string[];
  /** 该预设的上下文窗口（tokens），用于自动压缩阈值判定 */
  contextWindow?: number;
  /** 该厂商的建议单次输出上限（tokens），切换主 LLM 预设时自动填入 max_tokens */
  suggestedMaxTokens?: number;
  /** 是否需要 api_secret（文心等 OAuth/HMAC 鉴权） */
  needsSecret?: boolean;
  /** 是否需要 app_id */
  needsAppId?: boolean;
  /** 供应商 API 控制台/官网（获取 API Key 的页面），有值时显示跳转按钮 */
  consoleUrl?: string;
  /** 该厂商支持的 API 协议变体（≥2 时显示协议选择器）。
   *
   *  每项是 (provider_type, endpoint) 组合；缺省时仅有默认
   *  providerType + endpoint 一种（无选择器）。切换协议只覆盖
   *  provider_type 与 endpoint，不动 model / api_key。 */
  protocols?: ProviderProtocol[];
}

/** 单个协议变体：后端 provider_type + 该协议的端点 */
export interface ProviderProtocol {
  /** 后端 provider_type 值（openai / chat_completions / anthropic / …） */
  providerType: string;
  /** 协议显示名 i18n key（复用 config.proto_* 键） */
  labelKey?: string;
  /** 直接显示名（插件预设可用；优先于 labelKey） */
  label?: string;
  /** 该协议的接口端点 */
  endpoint: string;
}

/**
 * 预设是否包含指定的 (provider_type, endpoint) 组合 ——
 * 匹配默认协议或任一协议变体。endpoint 为空时仅按 provider_type 匹配。
 */
export const presetMatches = (p: ProviderPreset, type: string, endpoint: string): boolean =>
  (p.providerType === type && (endpoint === '' || p.endpoint === endpoint)) ||
  (p.protocols ?? []).some(
    (pr) => pr.providerType === type && (endpoint === '' || pr.endpoint === endpoint),
  );

/**
 * 厂商预设表。导出供 App.tsx 在 LLM 错误 toast 里反查：
 * 错误事件只带 endpoint，据此拿 consoleUrl 与显示名，给「余额不足」类
 * 错误挂上直达对应厂商控制台的动作。
 */
export const PROVIDER_PRESETS: ProviderPreset[] = [
  ...(bundled as ProviderPreset[]),
  { id: 'jev', labelKey: 'config.preset_jev', providerType: 'jev', endpoint: 'https://api.typesafe.ai/v1/systemone', defaultModel: 'jev-latest', mainModels: ['jev-latest'], consoleUrl: 'https://console.typesafe.ai/' },
  { id: 'custom', labelKey: 'config.preset_custom', providerType: 'chat_completions', endpoint: '', defaultModel: '', mainModels: [] },
];

/** 按端点查找错误提示使用的内置厂商；路径扩展必须位于同一来源。 */
export function findProviderPresetByEndpoint(endpoint: string): ProviderPreset | undefined {
  let target: URL;
  try { target = new URL(endpoint); } catch { return undefined; }
  const path = target.pathname.replace(/\/+$/, '').toLowerCase();
  return PROVIDER_PRESETS.find(preset =>
    [preset.endpoint, ...(preset.protocols ?? []).map(protocol => protocol.endpoint)]
      .some(endpoint => {
        if (!endpoint) return false;
        const base = new URL(endpoint);
        const basePath = base.pathname.replace(/\/+$/, '').toLowerCase();
        return target.origin === base.origin && (path === basePath || path.startsWith(basePath + '/'));
      }),
  );
}
