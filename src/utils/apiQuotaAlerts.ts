import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { findProviderPresetByEndpoint } from '../components/settings/providerPresets';

export type ApiQuotaErrorKind = 'insufficient_balance' | 'quota_exceeded';

export interface ApiQuotaAlert {
  id: string;
  endpoint: string;
  model: string;
  error_kind: ApiQuotaErrorKind;
  message_key: string;
  routes: string[];
  first_seen_at: number;
  last_seen_at: number;
  occurrences: number;
}

export interface ApiQuotaAlertPresentation {
  vendorName: string;
  consoleUrl?: string;
  badge: string;
  summary: string;
  routeSummary: string;
  relativeTime: string;
}

const ROUTE_LABELS: Record<string, { zh: string; ja: string; en: string }> = {
  main: { zh: '主模型', ja: 'メイン', en: 'Main' },
  companion: { zh: '陪伴对话', ja: '会話', en: 'Chat' },
  reasoning: { zh: '推理', ja: '推論', en: 'Reasoning' },
  work: { zh: '工作', ja: '仕事', en: 'Work' },
  execution: { zh: '执行', ja: '実行', en: 'Execution' },
  memory: { zh: '记忆', ja: '記憶', en: 'Memory' },
  consolidation: { zh: '记忆整理', ja: '記憶整理', en: 'Consolidation' },
  reflection: { zh: '反思', ja: '内省', en: 'Reflection' },
  diary: { zh: '日记', ja: '日記', en: 'Diary' },
  emotion_analysis: { zh: '情绪', ja: '感情', en: 'Emotion' },
  inner_monologue: { zh: '内心独白', ja: '独白', en: 'Monologue' },
  persona_evolution: { zh: '人格演化', ja: '人格', en: 'Persona' },
  simple_judge: { zh: '快速判断', ja: '簡易判定', en: 'Quick Judge' },
  vision: { zh: '视觉', ja: '視覚', en: 'Vision' },
  chat_partner: { zh: '聊天好友', ja: 'チャット相手', en: 'Chat Partner' },
  test: { zh: '连接测试', ja: '接続テスト', en: 'Test' },
};

function langPick(language: string, zh: string, ja: string, en: string): string {
  return language.startsWith('zh') ? zh : language.startsWith('ja') ? ja : en;
}

export function formatRouteLabel(route: string, language: string): string {
  const key = route.trim();
  const known = ROUTE_LABELS[key];
  if (known) return langPick(language, known.zh, known.ja, known.en);
  if (key.startsWith('companion_')) return key.slice('companion_'.length);
  return key || langPick(language, '默认路由', 'デフォルト', 'Default');
}

export function extractEndpointHost(endpoint: string): string {
  try {
    return new URL(endpoint).host || endpoint;
  } catch {
    return endpoint.replace(/^https?:\/\//i, '').split('/')[0] || endpoint;
  }
}

export function formatRelativeAlertTime(unixSeconds: number, nowMs: number, language: string): string {
  const deltaSeconds = Math.max(0, Math.floor(nowMs / 1000 - unixSeconds));
  if (deltaSeconds < 60) return langPick(language, '刚刚', 'たった今', 'Just now');
  const minutes = Math.floor(deltaSeconds / 60);
  if (minutes < 60) return langPick(language, `${minutes} 分钟前`, `${minutes} 分前`, `${minutes}m ago`);
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return langPick(language, `${hours} 小时前`, `${hours} 時間前`, `${hours}h ago`);
  const days = Math.floor(hours / 24);
  return langPick(language, `${days} 天前`, `${days} 日前`, `${days}d ago`);
}

export function presentApiQuotaAlert(
  alert: ApiQuotaAlert,
  language: string,
  t: (key: string, opts?: Record<string, unknown>) => string,
  nowMs = Date.now(),
): ApiQuotaAlertPresentation {
  const preset = findProviderPresetByEndpoint(alert.endpoint);
  const presetName = preset?.labelKey ? t(preset.labelKey) : '';
  const vendorName =
    presetName && presetName !== preset?.labelKey
      ? presetName
      : extractEndpointHost(alert.endpoint);
  const isBalance = alert.error_kind === 'insufficient_balance';
  const badge = isBalance
    ? langPick(language, '余额不足', '残高不足', 'Low Balance')
    : langPick(language, '额度已用尽', 'クォータ超過', 'Quota Exhausted');
  const summary = isBalance
    ? langPick(language, '账户余额不足，请充值后重试', '残高が不足しています。チャージしてください', 'Account balance insufficient')
    : langPick(language, 'API 配额已用尽，请检查账户额度', 'API クォータを使い果たしました', 'API quota exceeded');
  const routes = alert.routes.map((r) => formatRouteLabel(r, language));
  const routeSummary =
    routes.length <= 2
      ? routes.join(' · ')
      : `${routes.slice(0, 2).join(' · ')} +${routes.length - 2}`;
  return {
    vendorName,
    consoleUrl: preset?.consoleUrl,
    badge,
    summary,
    routeSummary,
    relativeTime: formatRelativeAlertTime(alert.last_seen_at, nowMs, language),
  };
}

export function normalizeAlertList(raw: unknown): ApiQuotaAlert[] {
  if (!Array.isArray(raw)) return [];
  return raw.filter(
    (item): item is ApiQuotaAlert =>
      Boolean(item)
      && typeof item === 'object'
      && typeof (item as ApiQuotaAlert).id === 'string'
      && typeof (item as ApiQuotaAlert).endpoint === 'string'
      && ((item as ApiQuotaAlert).error_kind === 'insufficient_balance'
        || (item as ApiQuotaAlert).error_kind === 'quota_exceeded'),
  );
}

/**
 * 订阅后端持久化的 API 额度/余额告警列表。
 *
 * 初始通过 `list_api_quota_alerts` 拉取，随后监听 `api:quota-alerts-changed` 实时更新。
 */
export function useApiQuotaAlerts() {
  const [alerts, setAlerts] = useState<ApiQuotaAlert[]>([]);

  const refresh = useCallback(async () => {
    try {
      const next = await invoke<ApiQuotaAlert[]>('list_api_quota_alerts');
      setAlerts(normalizeAlertList(next));
    } catch {
      // 预览或测试桩未实现该命令时静默保持空列表
    }
  }, []);

  useEffect(() => {
    let active = true;
    let unlisten: UnlistenFn | undefined;
    void (async () => {
      try {
        unlisten = await listen<ApiQuotaAlert[]>('api:quota-alerts-changed', (event) => {
          if (active) setAlerts(normalizeAlertList(event.payload));
        });
        if (!active) {
          unlisten?.();
          return;
        }
      } catch {
        // ignore
      }
      if (active) await refresh();
    })();
    return () => {
      active = false;
      unlisten?.();
    };
  }, [refresh]);

  const dismiss = useCallback(async (id: string) => {
    setAlerts((prev) => prev.filter((item) => item.id !== id));
    try {
      const next = await invoke<ApiQuotaAlert[]>('dismiss_api_quota_alert', { id });
      setAlerts(normalizeAlertList(next));
    } catch {
      // keep optimistic removal if stubbed
    }
  }, []);

  const clearAll = useCallback(async () => {
    setAlerts([]);
    try {
      const next = await invoke<ApiQuotaAlert[]>('clear_api_quota_alerts');
      setAlerts(normalizeAlertList(next));
    } catch {
      // ignore
    }
  }, []);

  return { alerts, refresh, dismiss, clearAll };
}
