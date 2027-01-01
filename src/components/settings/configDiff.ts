import type { ConfigObject, ConfigValue } from './ModelSettings';

export interface ConfigDiffEntry {
  key: string;
  value: ConfigValue;
}

const ATOMIC_TOP_KEYS = new Set(['routing_matrix', 'routing_tiers', 'provider_cache']);
const IGNORED_KEYS = new Set(['companion.game_processes']);

function isPlainObject(v: unknown): v is ConfigObject {
  return Boolean(v) && typeof v === 'object' && !Array.isArray(v);
}

function stableEquals(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (a === undefined || b === undefined) return a === b;
  try {
    return JSON.stringify(a) === JSON.stringify(b);
  } catch {
    return false;
  }
}

/**
 * Computes minimal changed config entries between baseline and current snapshot.
 * Preserves atomic top-level maps (`routing_matrix`, `routing_tiers`, `provider_cache`)
 * and skips runtime-owned keys (`companion.game_processes`).
 */
export function diffConfigEntries(
  baseline: ConfigObject | null,
  current: ConfigObject,
): ConfigDiffEntry[] {
  const entries: ConfigDiffEntry[] = [];

  for (const key of Object.keys(current)) {
    const nextVal = current[key];
    const baseVal = baseline ? baseline[key] : undefined;

    if (ATOMIC_TOP_KEYS.has(key)) {
      if (isPlainObject(nextVal) && !stableEquals(baseVal, nextVal)) {
        entries.push({ key, value: nextVal });
      }
      continue;
    }

    const walk = (baseObj: ConfigObject | undefined, nextObj: ConfigObject, prefix: string) => {
      for (const k of Object.keys(nextObj)) {
        const fullKey = `${prefix}.${k}`;
        if (IGNORED_KEYS.has(fullKey)) continue;
        const nv = nextObj[k];
        const bv = baseObj ? baseObj[k] : undefined;
        if (isPlainObject(nv)) {
          walk(isPlainObject(bv) ? bv : undefined, nv, fullKey);
        } else if (!stableEquals(bv, nv)) {
          entries.push({ key: fullKey, value: nv });
        }
      }
    };

    if (isPlainObject(nextVal)) {
      walk(isPlainObject(baseVal) ? baseVal : undefined, nextVal, key);
    } else if (!IGNORED_KEYS.has(key) && !stableEquals(baseVal, nextVal)) {
      entries.push({ key, value: nextVal });
    }
  }

  return entries;
}

/**
 * Returns true if the main LLM appears configured, including local providers
 * (such as Ollama / localhost endpoints) that do not require an API key.
 */
export function isMainLlmConfigured(config: ConfigObject): boolean {
  const ai = isPlainObject(config.ai) ? config.ai : undefined;
  if (!ai) return false;
  const apiKey = typeof ai.api_key === 'string' ? ai.api_key.trim() : '';
  if (apiKey.length > 0) return true;
  const provider = typeof ai.provider === 'string' ? ai.provider.trim().toLowerCase() : '';
  const endpoint = typeof ai.endpoint === 'string' ? ai.endpoint.trim().toLowerCase() : '';
  const model = typeof ai.model === 'string' ? ai.model.trim() : '';
  const isLocalProvider =
    provider === 'ollama'
    || endpoint.includes('localhost')
    || endpoint.includes('127.0.0.1');
  return isLocalProvider && model.length > 0;
}

/** A rejected key must remain dirty and be submitted again on the next save. */
export function acknowledgeConfig(
  baseline: ConfigObject | null,
  written: ConfigDiffEntry[],
): ConfigObject {
  const put = (parent: ConfigObject, [key, ...rest]: string[], value: ConfigValue): ConfigObject => {
    const child = parent[key];
    return { ...parent, [key]: rest.length ? put(isPlainObject(child) ? child : {}, rest, value) : value };
  };
  return written.reduce<ConfigObject>((next, entry) => put(next, entry.key.split('.'), entry.value), baseline ?? {});
}
