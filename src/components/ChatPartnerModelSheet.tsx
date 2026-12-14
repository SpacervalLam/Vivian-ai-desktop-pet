/**
 * 聊天专属角色的模型设置面板（iOS Sheet 形态）。
 *
 * 这个角色只在聊天窗口里存在，所以它的模型路由（`routing_matrix.chat_partner`）
 * 不放进通用设置页——配置入口就在她自己身上：点头像、详情页快捷圆钮、或私聊右上角菜单。
 */

import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { emit } from '@tauri-apps/api/event';
import { useTranslation } from 'react-i18next';
import { ChevronDown, Eye, EyeOff, X } from 'lucide-react';
import { useProviderPresets } from './settings/ModelSettings';

interface PartnerModel {
  provider_type?: string;
  model?: string;
  endpoint?: string;
  api_key?: string;
  temperature?: number | null;
  max_tokens?: number | null;
  context_window?: number | null;
}

interface PartnerModelState {
  route: string;
  configured: boolean;
  model: PartnerModel;
  fallback_route: string;
  fallback_model?: PartnerModel | null;
}

interface Props {
  partnerId: string;
  partnerName: string;
  onClose: () => void;
}

const rowLabelStyle: React.CSSProperties = {
  fontSize: 12,
  fontWeight: 500,
  color: 'var(--wx-text-secondary)',
  marginBottom: 5,
  display: 'block',
};

const fieldStyle: React.CSSProperties = {
  width: '100%',
  boxSizing: 'border-box',
  padding: '10px 12px',
  borderRadius: 12,
  border: '0.5px solid var(--wx-border)',
  background: 'var(--wx-search-bg)',
  color: 'var(--wx-text)',
  fontSize: 13.5,
  fontFamily: 'inherit',
  outline: 'none',
};

const ChatPartnerModelSheet: React.FC<Props> = ({ partnerId, partnerName, onClose }) => {
  const { t } = useTranslation();
  const presets = useProviderPresets().filter((preset) => preset.providerType !== 'jev');

  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState('');
  const [state, setState] = useState<PartnerModelState | null>(null);

  const [providerType, setProviderType] = useState('');
  const [model, setModel] = useState('');
  const [endpoint, setEndpoint] = useState('');
  const [apiKey, setApiKey] = useState('');
  const [showApiKey, setShowApiKey] = useState(false);
  const [temperature, setTemperature] = useState('');
  const [maxTokens, setMaxTokens] = useState('');

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);

  const load = useCallback(async () => {
    setLoading(true);
    setError('');
    try {
      const result = await invoke<PartnerModelState>('get_chat_partner_model', { partnerId });
      setState(result);
      const source = result.configured ? result.model : null;
      setProviderType(source?.provider_type || '');
      setModel(source?.model || '');
      setEndpoint(source?.endpoint || '');
      setApiKey(source?.api_key || '');
      setTemperature(source?.temperature != null ? String(source.temperature) : '');
      setMaxTokens(source?.max_tokens != null ? String(source.max_tokens) : '');
    } catch (e) {
      setError(typeof e === 'string' ? e : String(e));
    } finally {
      setLoading(false);
    }
  }, [partnerId]);

  useEffect(() => { void load(); }, [load]);

  const matchPreset = useCallback(
    (type: string, url: string) => presets.find((preset) => preset.providerType === type && preset.endpoint === url)
      ?? presets.find((preset) => preset.providerType === type),
    [presets],
  );
  const activePreset = useMemo(
    () => matchPreset(providerType, endpoint),
    [matchPreset, providerType, endpoint],
  );
  const presetSelectValue = providerType === 'custom' ? 'custom' : (activePreset?.id ?? '');

  const applyPreset = (presetId: string) => {
    const preset = presets.find((item) => item.id === presetId);
    if (!preset) return;
    setProviderType(preset.providerType);
    setEndpoint(preset.endpoint);
    if (preset.defaultModel) setModel(preset.defaultModel);
    if (preset.suggestedMaxTokens) setMaxTokens(String(preset.suggestedMaxTokens));
  };

  const save = async (next: PartnerModel | null) => {
    setSaving(true);
    setError('');
    try {
      await invoke('set_chat_partner_model', {
        partnerId,
        model: next
          ? {
            provider_type: next.provider_type ?? providerType,
            model: (next.model ?? model).trim(),
            endpoint: (next.endpoint ?? endpoint).trim(),
            api_key: next.api_key ?? apiKey,
            temperature: next.temperature === undefined
              ? (temperature.trim() ? Number(temperature) : null)
              : next.temperature,
            max_tokens: next.max_tokens === undefined
              ? (maxTokens.trim() ? Number(maxTokens) : null)
              : next.max_tokens,
            context_window: next.context_window ?? activePreset?.contextWindow ?? null,
          }
          : null,
      });
      await emit('toast:show', {
        message: next ? t('chat.partner_model_saved') : t('chat.partner_model_cleared'),
        type: 'success',
        duration: 2400,
        key: `partner-model-${Date.now()}`,
      });
      if (next) {
        onClose();
      } else {
        await load();
      }
    } catch (e) {
      setError(typeof e === 'string' ? e : String(e));
    } finally {
      setSaving(false);
    }
  };

  const fallbackLabel = (() => {
    const fb = state?.fallback_model;
    if (!fb) return '';
    const routeModel = (fb.model ?? '').trim();
    const routeProvider = (fb.provider_type ?? '').trim();
    if (!routeModel) return '';
    return routeProvider ? `${routeModel} · ${routeProvider}` : routeModel;
  })();

  const canSave = !saving && !!providerType && !!model.trim() && (providerType !== 'custom' || !!endpoint.trim());

  return (
    <div
      onClick={onClose}
      style={{
        position: 'absolute', inset: 0, zIndex: 9998,
        background: 'rgba(0, 0, 0, 0.42)',
        backdropFilter: 'blur(6px)',
        WebkitBackdropFilter: 'blur(6px)',
        display: 'flex', alignItems: 'flex-end', justifyContent: 'center',
        animation: 'fadeIn 0.18s ease',
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        onClick={(e) => e.stopPropagation()}
        className="vivian-scroll"
        style={{
          width: '100%', maxHeight: '88%', overflowY: 'auto',
          background: 'color-mix(in srgb, var(--wx-bg-surface) 94%, transparent)',
          backdropFilter: 'blur(28px) saturate(1.5)',
          WebkitBackdropFilter: 'blur(28px) saturate(1.5)',
          borderRadius: '28px 28px 0 0',
          borderTop: '1px solid var(--ios-glass-rim, var(--wx-border))',
          padding: '8px 18px 34px',
          boxShadow: '0 -16px 42px rgba(0, 0, 0, 0.3)',
        }}
      >
        {/* iOS Sheet Grabber */}
        <div style={{ display: 'flex', justifyContent: 'center', padding: '2px 0 10px' }}>
          <span style={{ width: 36, height: 5, borderRadius: 999, background: 'var(--wx-border)' }} />
        </div>

        <div style={{ display: 'flex', alignItems: 'center', gap: 8, marginBottom: 4 }}>
          <span style={{ fontSize: 17, fontWeight: 700, letterSpacing: -0.3, color: 'var(--wx-text)' }}>
            {t('chat.partner_model_title', { name: partnerName })}
          </span>
          <button
            type="button"
            onClick={onClose}
            aria-label={t('chat.btn_cancel', { defaultValue: '取消' })}
            style={{
              marginLeft: 'auto', width: 28, height: 28, borderRadius: '50%',
              border: 'none', background: 'var(--wx-search-bg)',
              color: 'var(--wx-text-secondary)', display: 'grid', placeItems: 'center',
              cursor: 'pointer', padding: 0,
            }}
          >
            <X size={15} strokeWidth={2.2} />
          </button>
        </div>
        <div style={{ fontSize: 12, lineHeight: 1.5, color: 'var(--wx-text-secondary)', marginBottom: 14 }}>
          {state?.configured
            ? t('chat.partner_model_hint_own', { route: state.route })
            : t('chat.partner_model_hint_follow', {
              route: state?.fallback_route ?? 'companion',
              model: fallbackLabel || t('chat.partner_model_unknown', { defaultValue: '未配置' }),
            })}
        </div>

        {loading ? (
          <div style={{ fontSize: 13, color: 'var(--wx-text-tertiary)', padding: '24px 0', textAlign: 'center' }}>
            {t('chat.partner_model_loading')}
          </div>
        ) : (
          <>
            <div style={{
              background: 'var(--wx-bg)',
              borderRadius: 18,
              padding: '12px 13px',
              border: '0.5px solid var(--wx-border-light)',
              display: 'flex',
              flexDirection: 'column',
              gap: 11,
              marginBottom: 12,
            }}>
              <div>
                <label style={rowLabelStyle} htmlFor="partner-model-provider">{t('chat.partner_model_provider')}</label>
                <div style={{ position: 'relative' }}>
                  <select
                    id="partner-model-provider"
                    value={presetSelectValue}
                    onChange={(e) => {
                      if (e.target.value === 'custom') { setProviderType('custom'); return; }
                      applyPreset(e.target.value);
                    }}
                    style={{
                      ...fieldStyle,
                      appearance: 'none',
                      WebkitAppearance: 'none',
                      paddingRight: 32,
                      cursor: 'pointer',
                      backgroundColor: 'var(--wx-bg-surface)',
                    }}
                  >
                    <option value="" disabled>{t('chat.partner_model_provider_placeholder')}</option>
                    {presets.map((preset) => (
                      <option key={preset.id} value={preset.id}>
                        {preset.label ?? (preset.labelKey ? t(preset.labelKey) : preset.providerType)}
                      </option>
                    ))}
                    <option value="custom">{t('chat.partner_model_provider_custom')}</option>
                  </select>
                  <ChevronDown size={15} style={{ position: 'absolute', right: 11, top: '50%', transform: 'translateY(-50%)', pointerEvents: 'none', color: 'var(--wx-text-tertiary)' }} />
                </div>
              </div>

              <div>
                <label style={rowLabelStyle} htmlFor="partner-model-name">{t('chat.partner_model_model')}</label>
                <input
                  id="partner-model-name"
                  list="partner-model-suggestions"
                  value={model}
                  onChange={(e) => setModel(e.target.value)}
                  placeholder={activePreset?.defaultModel || 'gpt-4o / claude-sonnet-4-5'}
                  style={fieldStyle}
                />
                {activePreset?.mainModels && activePreset.mainModels.length > 0 && (
                  <datalist id="partner-model-suggestions">
                    {activePreset.mainModels.map((item) => (
                      <option key={item} value={item} />
                    ))}
                  </datalist>
                )}
              </div>

              <div>
                <label style={rowLabelStyle} htmlFor="partner-model-endpoint">{t('chat.partner_model_endpoint')}</label>
                <input
                  id="partner-model-endpoint"
                  value={endpoint}
                  onChange={(e) => setEndpoint(e.target.value)}
                  placeholder="https://api.openai.com/v1"
                  style={fieldStyle}
                />
              </div>

              <div>
                <label style={rowLabelStyle} htmlFor="partner-model-key">{t('chat.partner_model_api_key')}</label>
                <div style={{ position: 'relative' }}>
                  <input
                    id="partner-model-key"
                    type={showApiKey ? 'text' : 'password'}
                    value={apiKey}
                    onChange={(e) => setApiKey(e.target.value)}
                    placeholder={providerType === 'ollama'
                      ? t('chat.partner_model_api_key_optional')
                      : 'sk-...'}
                    style={{ ...fieldStyle, paddingRight: 36 }}
                  />
                  <button
                    type="button"
                    onClick={() => setShowApiKey((v) => !v)}
                    aria-label={showApiKey ? t('chat.hide_password') : t('chat.show_password')}
                    title={showApiKey ? t('chat.hide_password') : t('chat.show_password')}
                    style={{
                      position: 'absolute',
                      right: 6,
                      top: '50%',
                      transform: 'translateY(-50%)',
                      width: 28,
                      height: 28,
                      borderRadius: 8,
                      border: 'none',
                      background: 'transparent',
                      color: 'var(--wx-text-secondary)',
                      display: 'grid',
                      placeItems: 'center',
                      cursor: 'pointer',
                    }}
                  >
                    {showApiKey ? <EyeOff size={15} strokeWidth={2} /> : <Eye size={15} strokeWidth={2} />}
                  </button>
                </div>
              </div>

              <div style={{ display: 'flex', gap: 10 }}>
                <div style={{ flex: 1 }}>
                  <label style={rowLabelStyle} htmlFor="partner-model-temp">{t('chat.partner_model_temperature')}</label>
                  <input
                    id="partner-model-temp"
                    type="number"
                    step="0.1"
                    min="0"
                    max="2"
                    value={temperature}
                    onChange={(e) => setTemperature(e.target.value)}
                    placeholder="0.8"
                    style={fieldStyle}
                  />
                </div>
                <div style={{ flex: 1 }}>
                  <label style={rowLabelStyle} htmlFor="partner-model-tokens">{t('chat.partner_model_max_tokens')}</label>
                  <input
                    id="partner-model-tokens"
                    type="number"
                    min="64"
                    step="64"
                    value={maxTokens}
                    onChange={(e) => setMaxTokens(e.target.value)}
                    placeholder={activePreset?.suggestedMaxTokens ? String(activePreset.suggestedMaxTokens) : '2048'}
                    style={fieldStyle}
                  />
                </div>
              </div>
            </div>

            {error && (
              <div role="alert" style={{ fontSize: 12, color: '#FF453A', marginBottom: 12, wordBreak: 'break-word', padding: '8px 12px', borderRadius: 12, background: 'rgba(255,69,58,0.1)' }}>
                {error}
              </div>
            )}

            <div style={{ display: 'flex', gap: 8 }}>
              {state?.configured && (
                <button
                  type="button"
                  disabled={saving}
                  onClick={() => void save(null)}
                  style={{
                    padding: '11px 14px', borderRadius: 22,
                    border: '0.5px solid var(--wx-border)',
                    background: 'var(--wx-search-bg)', color: 'var(--wx-text-secondary)',
                    fontSize: 13, fontWeight: 500, cursor: saving ? 'default' : 'pointer', fontFamily: 'inherit',
                  }}
                >
                  {t('chat.partner_model_reset')}
                </button>
              )}
              <button
                type="button"
                disabled={!canSave}
                onClick={() => void save({})}
                style={{
                  flex: 1, padding: '11px 16px', borderRadius: 22, border: 'none',
                  background: canSave ? 'var(--wx-accent, #007aff)' : 'var(--wx-bg-active)',
                  color: canSave ? '#fff' : 'var(--wx-text-tertiary)',
                  boxShadow: canSave ? 'inset 0 1px 0 rgba(255,255,255,0.32), 0 3px 10px rgba(0,122,255,0.24)' : 'none',
                  fontSize: 14, fontWeight: 600,
                  cursor: canSave ? 'pointer' : 'default', fontFamily: 'inherit',
                }}
              >
                {saving ? t('chat.partner_model_saving') : t('chat.partner_model_save')}
              </button>
            </div>
          </>
        )}
      </div>
    </div>
  );
};

export default ChatPartnerModelSheet;
