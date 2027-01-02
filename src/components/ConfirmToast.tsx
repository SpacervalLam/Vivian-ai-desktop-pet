import '../styles/desktopGlass.css';
import React, { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { emit } from '@tauri-apps/api/event';
import { useTranslation } from 'react-i18next';
import { characterName } from '../characters';
import {
  describeStepTarget,
  desktopExpectLabel,
  desktopStepKindLabel,
  formatSanitizedDesktopArgs,
  parseDesktopActionArgs,
  parseDesktopPlanArgs,
} from '../utils/desktopToolFormat';

export type ConfirmRiskLevel = 'low' | 'medium' | 'high';
export type AllowAlwaysScope = 'persistent' | 'session' | 'task' | 'once';

export type ConfirmAction = 'deny' | 'allow_once' | 'allow_always';

export interface ConfirmToastProps {
  requestId: number;
  tool: string;
  reason: string;
  riskLevel: ConfirmRiskLevel;
  allowAlwaysScope: AllowAlwaysScope;
  /** 发起请求的角色 ID（用于卡片上标注是哪个智能体在请求） */
  charId?: string;
  /** 工具参数（渲染为参数明细，让用户看到具体操作对象） */
  args?: unknown;
  inline?: boolean;
  onDone: () => void;
}

/** Keep the complete command available for inspection. */
function formatArgs(args: unknown): string {
  if (!args || typeof args !== 'object' || Array.isArray(args)) return '';
  return Object.entries(args as Record<string, unknown>)
    .map(([key, value]) => `${key}: ${typeof value === 'string' ? value : JSON.stringify(value, null, 2)}`)
    .join('\n\n');
}

/** 角色 ID → 显示名 */
function charName(id?: string): string {
  if (!id) return '';
  const resolved = characterName(id);
  return resolved === id ? id.charAt(0).toUpperCase() + id.slice(1) : resolved;
}

/** create_tool 请求的参数结构（预览卡片渲染用） */
interface CreateToolArgs {
  name?: string;
  description?: string;
  parameters?: unknown;
  script?: string;
  deferred?: boolean;
}

/** create_plugin 请求的参数结构（预览卡片渲染用） */
interface CreatePluginArgs {
  name?: string;
  version?: string;
  description?: string;
  skills?: Array<{ filename?: string; content?: string }>;
  tools?: Array<{ name?: string; description?: string; script?: string }>;
  mcpServers?: Array<{ id?: string; name?: string; command?: string; args?: string[] }>;
  providers?: Array<{ id?: string }>;
}

/** 预览卡片字段标签样式 */
const previewLabel: React.CSSProperties = {
  fontSize: 11,
  fontWeight: 600,
  color: 'var(--panel-text-tertiary)',
  marginBottom: 2,
};

const hintStyle: React.CSSProperties = { ...previewLabel, fontSize: 11.5, fontWeight: 400 };

/** 预览卡片内容块样式 */
const previewValue: React.CSSProperties = {
  fontSize: 12,
  lineHeight: 1.5,
  color: 'var(--panel-text)',
  wordBreak: 'break-word',
  whiteSpace: 'pre-wrap',
  marginBottom: 8,
};

/**
 * 脚本/schema 等长文本的滚动预览样式。
 *
 * 底色必须走主题变量：写死的深灰 6%（`rgba(44, 44, 44, 0.06)`）落在深色暖调主题的
 * #373028 底上几乎不可见，代码块看着像"没有背景"。`--panel-bg-surface` 由三套主题
 * 各自定义（深色为浅色 5% 叠加），底色因此跟随主题。
 */
const previewCode: React.CSSProperties = {
  ...previewValue,
  fontFamily: 'Consolas, "Courier New", monospace',
  fontSize: 11,
  background: 'var(--panel-bg-surface)',
  borderRadius: 6,
  padding: '6px 8px',
  maxHeight: 150,
  overflowY: 'auto',
  whiteSpace: 'pre',
  wordBreak: 'break-all',
};

const desktopPanelStyle: React.CSSProperties = { margin: '12px 0 14px' };
const chipRowStyle: React.CSSProperties = {
  display: 'flex', flexWrap: 'wrap', alignItems: 'center', gap: '6px 10px', marginBottom: 8,
};
const chipBaseStyle: React.CSSProperties = {
  fontSize: 11.5, fontWeight: 500, lineHeight: 1.5, color: 'var(--silver-muted)',
  maxWidth: '100%', overflowWrap: 'anywhere',
};
const modeStyle: React.CSSProperties = {
  ...chipBaseStyle, padding: '3px 9px', borderRadius: 9,
  background: 'color-mix(in srgb, currentColor 10%, transparent)',
};
const chipBgStyle: React.CSSProperties = { ...modeStyle, color: 'var(--silver-blue)' };
const chipFgStyle: React.CSSProperties = { ...modeStyle, color: 'light-dark(#93550e, #ffcd86)' };
const chipRiskyStyle: React.CSSProperties = {
  ...modeStyle, fontWeight: 600, color: 'light-dark(#ab3143, #ffacbb)',
};
const chipVerifyStyle: React.CSSProperties = { ...chipBaseStyle, color: 'var(--silver-blue)' };
const stepListStyle: React.CSSProperties = {
  listStyle: 'none', margin: 0, padding: 0, maxHeight: 184, overflowY: 'auto', scrollbarWidth: 'thin',
};
const stepItemStyle = (risky?: boolean): React.CSSProperties => ({
  display: 'grid', gridTemplateColumns: '22px minmax(0, 1fr)', gap: 9, alignItems: 'start',
  padding: '9px 3px', borderTop: '1px solid var(--silver-line)',
  background: risky ? 'color-mix(in srgb, var(--panel-danger) 6%, transparent)' : undefined,
});
const stepNumStyle = (risky?: boolean): React.CSSProperties => ({
  width: 22, height: 22, borderRadius: '50%', display: 'grid', placeItems: 'center',
  fontSize: 11, fontWeight: 600, fontVariantNumeric: 'tabular-nums',
  background: 'var(--silver-wash)', boxShadow: 'inset 0 1px var(--silver-gleam)',
  color: risky ? 'var(--panel-danger)' : 'var(--silver-blue)',
});
const stepKindStyle: React.CSSProperties = { ...chipBaseStyle, marginRight: 2 };
const stepTargetStyle: React.CSSProperties = {
  ...chipBaseStyle, fontVariantNumeric: 'tabular-nums',
};
const takeoverNoteStyle: React.CSSProperties = {
  marginTop: 10, paddingTop: 9, borderTop: '1px solid var(--silver-line)',
  fontSize: 12, lineHeight: 1.6, color: 'var(--silver-muted)',
};

/** 无操作自动视为拒绝的倒计时秒数 */
const COUNTDOWN_SECONDS = 120;

const riskAccent: Record<ConfirmRiskLevel, string> = {
  low: 'var(--silver-blue)',
  medium: 'var(--panel-warning)',
  high: 'var(--panel-danger)',
};

/**
 * 工具执行确认卡片：拒绝 / 放行一次 / 始终允许（信任应用或本次运行允许）三按钮，
 * COUNTDOWN_SECONDS 秒内无操作自动按拒绝处理，回传后通知父级移除自身。
 */
const ConfirmToast: React.FC<ConfirmToastProps> = ({
  requestId,
  tool,
  reason,
  riskLevel,
  allowAlwaysScope,
  charId,
  args,
  inline = false,
  onDone,
}) => {
  const { t } = useTranslation();
  const [visible, setVisible] = useState(inline);
  const [remaining, setRemaining] = useState(COUNTDOWN_SECONDS);
  const respondedRef = useRef(false);
  const [inspecting, setInspecting] = useState(false);
  const [submissionError, setSubmissionError] = useState('');

  const respond = useCallback(
    (action: ConfirmAction) => {
      if (respondedRef.current) return;
      respondedRef.current = true;
      setSubmissionError('');
      void (async () => {
        try {
          await invoke<boolean>('confirm_tool_execution', { requestId, action });
          await emit('toast:confirm_done', { request_id: requestId }).catch(err => {
            console.warn('[ConfirmToast] 确认已提交，但移除通知发送失败:', err);
          });
          setVisible(false);
          window.setTimeout(onDone, 250);
        } catch (err) {
          respondedRef.current = false;
          setRemaining(value => Math.max(value, 30));
          setSubmissionError(t('tool_confirm.submit_failed'));
          console.warn('[ConfirmToast] 确认结果回传失败:', err);
        }
      })();
    },
    [requestId, onDone, t],
  );

  useEffect(() => {
    setVisible(true);
  }, []);

  useEffect(() => {
    if (inline || inspecting) return;
    const timer = window.setInterval(() => setRemaining((r) => r - 1), 1000);
    return () => window.clearInterval(timer);
  }, [inline, inspecting]);

  useEffect(() => {
    if (!inline && remaining <= 0) respond('deny');
  }, [inline, remaining, respond]);

  const accent = riskAccent[riskLevel];
  const isPlan = tool === 'plan_task';
  const isDesktopPlan = tool === 'computer_plan';
  const isDesktopAction = tool === 'computer_action';
  const operation = args as { action?: string; locate?: { target?: string }; include_screenshot?: boolean; save?: boolean; copy_to_clipboard?: boolean } | undefined;
  const observing = tool === 'computer_state' && operation?.action === 'observe';
  const desktop = isDesktopPlan || isDesktopAction;
  const desktopPlan = isDesktopPlan ? parseDesktopPlanArgs(args) : null;
  const desktopAction = isDesktopAction ? parseDesktopActionArgs(args) : null;
  const steps = isPlan ? (args as { steps?: { description: string; tool_hint?: string }[] })?.steps : undefined;
  const isCreateTool = tool === 'create_tool';
  const isCreatePlugin = tool === 'create_plugin';
  const isInstallPlugin = tool === 'install_plugin';
  const isCapabilityCreate = isCreateTool || isCreatePlugin || isInstallPlugin;
  const createArgs: CreateToolArgs = isCreateTool && args && typeof args === 'object'
    ? (args as CreateToolArgs)
    : {};
  const pluginArgs: CreatePluginArgs = isCreatePlugin && args && typeof args === 'object'
    ? (args as CreatePluginArgs)
    : {};
  const argsText = isCapabilityCreate || isPlan
    ? ''
    : (desktop || observing)
      ? formatSanitizedDesktopArgs(args)
      : formatArgs(args);
  let sessionHint = '';
  if (tool === 'open_url') {
    const url = (args as { url?: unknown } | undefined)?.url;
    if (typeof url === 'string') {
      try {
        const page = new URL(url);
        if (['https:', 'http:'].includes(page.protocol) && !page.username && !page.password) {
          sessionHint = t('tool_confirm.session_navigation', { origin: page.origin });
        }
      } catch { /* The backend rejects malformed navigation targets. */ }
    }
  } else if (observing) {
    sessionHint = operation?.locate
      ? t('tool_confirm.session_locate')
      : operation?.include_screenshot === false
        ? t('tool_confirm.session_observe_text')
        : t('tool_confirm.session_observe');
  } else if (tool === 'computer_action' && operation?.action === 'scroll') {
    sessionHint = t('tool_confirm.session_scroll');
  } else if (tool === 'take_screenshot' && !operation?.save && !operation?.copy_to_clipboard) {
    sessionHint = t('tool_confirm.session_capture');
  }
  const allowRepeat = !isPlan && !isCapabilityCreate && allowAlwaysScope !== 'once';
  const alwaysLabel = allowAlwaysScope === 'task' ? t('tool_confirm.allow_task') : isCapabilityCreate
    ? t('tool_confirm.allow_session_create')
    : allowAlwaysScope === 'persistent'
      ? t('tool_confirm.trust_app')
      : t('tool_confirm.allow_session');
  const onceLabel = isPlan
    ? t('tool_confirm.plan_approve')
    : isDesktopPlan
      ? t('tool_confirm.desktop_plan_approve', { defaultValue: '执行计划' })
      : isCapabilityCreate && !isInstallPlugin
        ? t('tool_confirm.create_once')
        : t('tool_confirm.allow_once');
  const headerTitle = isPlan
    ? t('tool_confirm.plan_title')
    : isDesktopPlan
      ? t('tool_confirm.desktop_plan_title', { defaultValue: '审阅桌面操作计划' })
      : isDesktopAction
        ? t('tool_confirm.desktop_action_title', { defaultValue: '确认桌面操作' })
        : isCreatePlugin
          ? t('tool_confirm.create_plugin_title')
          : isCreateTool
            ? t('tool_confirm.create_title')
            : observing
              ? t(operation?.locate ? 'tool_confirm.locate_title' : 'tool_confirm.observe_title')
              : t('tool_confirm.title');

  // Keep approval shortcuts inside the focused, visible card. A kept-alive page
  // must never approve a request from a key pressed elsewhere in the window.
  const onApprovalKey = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (!inline || !visible || event.defaultPrevented || event.repeat || event.nativeEvent.isComposing
      || !event.altKey || event.ctrlKey || event.metaKey || event.shiftKey
      || !event.currentTarget.contains(document.activeElement)
      || !event.currentTarget.getClientRects().length
      || event.currentTarget.closest('[inert], [aria-hidden="true"]')) return;
    const key = event.key.toLowerCase();
    const action = key === 'y' ? 'allow_once' : key === 'n' ? 'deny'
      : key === 'a' && allowRepeat ? 'allow_always' : null;
    if (!action) return;
    event.preventDefault();
    event.stopPropagation();
    respond(action);
  };

  const kbdStyle: React.CSSProperties = {
    marginLeft: 6,
    padding: '1px 4px',
    borderRadius: 4,
    fontSize: 10,
    fontFamily: 'Consolas, monospace',
    opacity: 0.72,
    border: '1px solid currentColor',
    lineHeight: 1.2,
  };

  return (
    <div
      className="vivian-glass vivian-toast toast-consent"
      data-visible={visible}
      data-inline={inline}
      onKeyDown={inline ? onApprovalKey : undefined}
      onMouseEnter={() => setInspecting(true)}
      onMouseLeave={() => setInspecting(false)}
      onFocusCapture={() => setInspecting(true)}
      onBlurCapture={event => { if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setInspecting(false); }}
    >
      {riskLevel === 'high' && <span
        style={{
          position: 'absolute',
          left: 0,
          top: 0,
          bottom: 0,
          width: 3.5,
          background: accent,
        }}
      />}
      <div style={{ display: 'flex', alignItems: 'center', gap: 8, marginBottom: 6 }}>
        <svg
          width={19}
          height={19}
          viewBox="0 0 24 24"
          fill="none"
          aria-hidden
          style={{ color: accent, flexShrink: 0 }}
        >
          {!desktop && <circle cx={12} cy={12} r={10} fill="currentColor" opacity={0.16} />}
          <path
            d={desktop
              ? 'M4 4.5 9 20l3.3-6.8L20 10 4 4.5Zm9 9 5 5'
              : 'M9.6 9.5a2.5 2.5 0 1 1 3.4 2.3c-.8.3-1.2 1-1.2 1.8M11.8 16.6h.01'}
            stroke="currentColor"
            strokeWidth={desktop ? 1.8 : 2.1}
            strokeLinecap="round"
            strokeLinejoin="round"
          />
        </svg>
        <span style={{ fontWeight: 600, fontSize: 14, letterSpacing: '-0.01em' }}>{headerTitle}</span>
        {charId && (
          <span
            style={{ fontSize: 12, color: 'var(--silver-muted)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}
          >
            {charName(charId)}
          </span>
        )}
        {!inline && (
          <span
            style={{
              marginLeft: 'auto',
              display: 'inline-flex',
              alignItems: 'center',
              gap: 5,
              fontSize: 11,
              color: 'var(--panel-text-tertiary)',
              fontVariantNumeric: 'tabular-nums',
            }}
          >
            {inspecting && (
              <span
                style={{
                  padding: '1px 6px',
                  borderRadius: 999,
                  fontSize: 10,
                  fontWeight: 600,
                  background: 'var(--panel-bg-surface)',
                  color: 'var(--panel-text-secondary, var(--panel-text-tertiary))',
                  border: '1px solid var(--panel-border)',
                }}
              >
                {t('tool_confirm.desktop_countdown_paused', { defaultValue: '已暂停' })}
              </span>
            )}
            <span>{Math.max(remaining, 0)}s</span>
          </span>
        )}
      </div>

      <div className="consent-body">
        <div style={{ wordBreak: 'break-word', whiteSpace: 'pre-wrap', marginBottom: 4 }}>
          {reason}
        </div>

        {observing && operation?.locate?.target && <div style={hintStyle}>{t('tool_confirm.local_model_hint')}</div>}
        {allowAlwaysScope === 'task' && <div style={hintStyle}>{t('tool_confirm.task_input_hint')}</div>}
        {allowAlwaysScope === 'once' && <div style={hintStyle}>{t('tool_confirm.single_input_hint')}</div>}
        {sessionHint && allowAlwaysScope === 'session' && <div style={hintStyle}>{sessionHint}</div>}
        {isDesktopPlan && desktopPlan ? (
          <div style={desktopPanelStyle}>
            <div style={chipRowStyle}>
              <span style={desktopPlan.background ? chipBgStyle : chipFgStyle}>
                {desktopPlan.background
                  ? t('tool_confirm.desktop_mode_bg', { defaultValue: '后台免抢焦' })
                  : t('tool_confirm.desktop_mode_fg', { defaultValue: '前台窗口' })}
              </span>
              {typeof desktopPlan.window?.pid === 'number' && (
                <span style={chipBaseStyle}>
                  {t('tool_confirm.desktop_pid_badge', { pid: desktopPlan.window.pid, defaultValue: `进程 #${desktopPlan.window.pid}` })}
                </span>
              )}
              <span style={chipBaseStyle}>
                {t('tool_confirm.desktop_steps_count', { n: desktopPlan.steps.length, defaultValue: `${desktopPlan.steps.length} 步` })}
              </span>
              {desktopPlan.done && (
                <span style={chipVerifyStyle}>
                  {t('tool_confirm.desktop_done_verify', { defaultValue: '含终态核验' })}
                </span>
              )}
            </div>
            <ol style={stepListStyle}>
              {desktopPlan.steps.map((step, index) => {
                const target = describeStepTarget(step, t);
                const expectText = desktopExpectLabel(step.expect, t);
                return (
                  <li key={index} style={stepItemStyle(step.risky)}>
                    <span style={stepNumStyle(step.risky)}>{index + 1}</span>
                    <div style={{ minWidth: 0, display: 'flex', flexDirection: 'column', gap: 3 }}>
                      <div style={{ display: 'flex', flexWrap: 'wrap', alignItems: 'center', gap: 5 }}>
                        <span style={stepKindStyle}>{desktopStepKindLabel(step.kind, t)}</span>
                        <span style={{ fontSize: 12.5, fontWeight: 600, color: 'var(--panel-text)', overflowWrap: 'anywhere' }}>
                          {step.title || desktopStepKindLabel(step.kind, t)}
                        </span>
                        {step.risky && (
                          <span style={chipRiskyStyle}>
                            {t('tool_confirm.desktop_step_risky', { defaultValue: '高风险' })}
                          </span>
                        )}
                      </div>
                      {(target || expectText) && (
                        <div style={{ display: 'flex', flexWrap: 'wrap', alignItems: 'center', gap: 5, fontSize: 11, color: 'var(--panel-text-tertiary)' }}>
                          {target && <span style={stepTargetStyle}>{target}</span>}
                          {expectText && <span style={chipVerifyStyle}>{expectText}</span>}
                        </div>
                      )}
                    </div>
                  </li>
                );
              })}
            </ol>
            <div style={takeoverNoteStyle}>
              {desktopPlan.background
                ? t('tool_confirm.desktop_bg_takeover_hint', { defaultValue: '后台直控不抢占焦点或鼠标；连按 Esc×2 可随时急停。' })
                : t('tool_confirm.desktop_takeover_hint', { defaultValue: '执行期间移动鼠标、按键或连按 Esc×2 可随时接管暂停。' })}
            </div>
            {argsText && (
              <details style={{ marginTop: 6 }}>
                <summary style={{ cursor: 'pointer', color: 'var(--panel-text-tertiary)', fontSize: 11.5 }}>
                  {t('tool_confirm.desktop_sanitized_details', { defaultValue: '查看脱敏参数' })}
                </summary>
                <pre style={{ ...previewCode, whiteSpace: 'pre-wrap', maxHeight: 140, marginTop: 6 }}>{argsText}</pre>
              </details>
            )}
          </div>
        ) : isDesktopAction && desktopAction ? (
          <div style={desktopPanelStyle}>
            <div style={{ ...chipRowStyle, marginBottom: 0 }}>
              <span style={desktopAction.background ? chipBgStyle : chipFgStyle}>
                {desktopAction.background
                  ? t('tool_confirm.desktop_mode_bg', { defaultValue: '后台免抢焦' })
                  : t('tool_confirm.desktop_mode_fg', { defaultValue: '前台窗口' })}
              </span>
              <span style={chipBaseStyle}>{desktopStepKindLabel(desktopAction.action, t)}</span>
              {typeof desktopAction.window?.pid === 'number' && (
                <span style={chipBaseStyle}>
                  {t('tool_confirm.desktop_pid_badge', { pid: desktopAction.window.pid, defaultValue: `进程 #${desktopAction.window.pid}` })}
                </span>
              )}
              {(() => {
                const target = describeStepTarget(
                  {
                    kind: desktopAction.action,
                    element_index: desktopAction.element_index,
                    label: desktopAction.label,
                    x: desktopAction.x,
                    y: desktopAction.y,
                    keys: desktopAction.keys,
                    text: desktopAction.text,
                  },
                  t,
                );
                return target ? <span style={stepTargetStyle}>{target}</span> : null;
              })()}
              {desktopAction.observe_after !== false && !(desktopAction.background && desktopAction.action === 'move') && (
                <span style={chipBaseStyle}>{t('tool_confirm.desktop_observe_after', { defaultValue: '操作后观察' })}</span>
              )}
              {desktopAction.verify && (
                <span style={chipVerifyStyle}>{t('tool_confirm.desktop_with_verify', { defaultValue: '含后置核验' })}</span>
              )}
            </div>
            <div style={takeoverNoteStyle}>
              {desktopAction.background && desktopAction.element_index == null && (desktopAction.action === 'click' || desktopAction.action === 'key')
                ? t('tool_confirm.desktop_canvas_hint', { defaultValue: '向非活动窗口发送一次操作。应用可能自行激活或忽略消息。不会接管键鼠或自动重试。' })
                : desktopAction.background && desktopAction.action === 'move'
                ? t('tool_confirm.desktop_pointer_hint', { defaultValue: '只定位虚拟指针，不向应用发送输入。' })
                : desktopAction.background
                ? t('tool_confirm.desktop_bg_takeover_hint', { defaultValue: '后台直控不抢占焦点或鼠标；连按 Esc×2 可随时急停。' })
                : t('tool_confirm.desktop_takeover_hint', { defaultValue: '执行期间移动鼠标、按键或连按 Esc×2 可随时接管暂停。' })}
            </div>
            {argsText && (
              <details style={{ marginTop: 6 }}>
                <summary style={{ cursor: 'pointer', color: 'var(--panel-text-tertiary)', fontSize: 11.5 }}>
                  {t('tool_confirm.desktop_sanitized_details', { defaultValue: '查看脱敏参数' })}
                </summary>
                <pre style={{ ...previewCode, whiteSpace: 'pre-wrap', maxHeight: 140, marginTop: 6 }}>{argsText}</pre>
              </details>
            )}
          </div>
        ) : isPlan && Array.isArray(steps) ? (
          <div style={{ marginBottom: 10 }}>
            <ol style={{ listStyle: 'decimal', paddingLeft: 22, marginBlock: 8, maxHeight: 180, overflowY: 'auto', overflowWrap: 'anywhere' }}>
              {steps.map((step, index) => <li key={index} style={{ marginBottom: 5 }}>
                {step.description} {step.tool_hint && <code style={{ color: accent }}>{step.tool_hint}</code>}
              </li>)}
            </ol>
            <div style={previewLabel}>{t('tool_confirm.plan_hint')}</div>
          </div>
        ) : isCreateTool ? (
          <div style={{ marginBottom: 10 }}>
            <div style={previewLabel}>{t('tool_confirm.field_name')}</div>
            <div style={{ ...previewValue, fontFamily: 'Consolas, "Courier New", monospace' }}>
              {createArgs.name || '?'}
            </div>

            <div style={previewLabel}>{t('tool_confirm.field_description')}</div>
            <div style={previewValue}>{createArgs.description || ''}</div>

            <div style={previewLabel}>{t('tool_confirm.field_params')}</div>
            <div style={previewCode}>
              {createArgs.parameters && Object.keys(createArgs.parameters as object).length > 0
                ? JSON.stringify(createArgs.parameters, null, 2)
                : t('tool_confirm.no_params')}
            </div>

            <div style={previewLabel}>{t('tool_confirm.field_script')}</div>
            <div style={previewCode}>{createArgs.script || ''}</div>

            <div style={previewLabel}>{t('tool_confirm.field_risk')}</div>
            <div style={previewValue}>{t('tool_confirm.risk_shell')}</div>

            <div style={previewLabel}>{t('tool_confirm.field_injection')}</div>
            <div style={previewValue}>
              {createArgs.deferred
                ? t('tool_confirm.injection_deferred')
                : t('tool_confirm.injection_always')}
            </div>
          </div>
        ) : isCreatePlugin ? (
          <div style={{ marginBottom: 10 }}>
            <div style={previewLabel}>{t('tool_confirm.field_name')}</div>
            <div style={{ ...previewValue, fontFamily: 'Consolas, "Courier New", monospace' }}>
              {pluginArgs.name || '?'} <span style={{ color: 'var(--panel-text-tertiary)' }}>v{pluginArgs.version || ''}</span>
            </div>

            <div style={previewLabel}>{t('tool_confirm.field_description')}</div>
            <div style={previewValue}>{pluginArgs.description || ''}</div>

            <div style={previewLabel}>{t('tool_confirm.field_skills')}</div>
            <div style={previewValue}>
              {pluginArgs.skills && pluginArgs.skills.length > 0
                ? pluginArgs.skills.map((s) => s.filename).join('、')
                : t('tool_confirm.plugin_none')}
            </div>

            <div style={previewLabel}>{t('tool_confirm.field_tools')}</div>
            {pluginArgs.tools && pluginArgs.tools.length > 0 ? (
              pluginArgs.tools.map((toolDef, i) => (
                <div key={i} style={{ marginBottom: 6 }}>
                  <div style={{ ...previewValue, fontWeight: 600, marginBottom: 0 }}>{toolDef.name}</div>
                  <div style={previewCode}>{toolDef.script || ''}</div>
                </div>
              ))
            ) : (
              <div style={previewValue}>{t('tool_confirm.plugin_none')}</div>
            )}

            <div style={previewLabel}>{t('tool_confirm.field_mcp')}</div>
            {pluginArgs.mcpServers && pluginArgs.mcpServers.length > 0 ? (
              pluginArgs.mcpServers.map((m, i) => (
                <div key={i} style={previewCode}>
                  {m.command}{m.args && m.args.length > 0 ? ` ${m.args.join(' ')}` : ''}
                  {'  '}（{m.id}）
                </div>
              ))
            ) : (
              <div style={previewValue}>{t('tool_confirm.plugin_none')}</div>
            )}

            <div style={previewLabel}>{t('tool_confirm.field_providers')}</div>
            <div style={previewValue}>
              {pluginArgs.providers && pluginArgs.providers.length > 0
                ? pluginArgs.providers.map((p) => p.id).join('、')
                : t('tool_confirm.plugin_none')}
            </div>
          </div>
        ) : isInstallPlugin ? (
          <div style={{ marginBottom: 10 }}>
            <div style={previewLabel}>{tool}</div>
            <pre style={{ ...previewCode, whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>{JSON.stringify(args, null, 2)}</pre>
          </div>
        ) : (
          argsText && (
            <details open={inline} style={{ marginBottom: 10 }}>
              <summary style={{ cursor: 'pointer', color: 'var(--panel-text-tertiary)', fontSize: 12 }}>
                {t(observing ? 'tool_confirm.desktop_sanitized_details' : tool === 'run_command' ? 'tool_confirm.command_details' : 'tool_confirm.operation_details')}
              </summary>
              <pre style={{ ...previewCode, whiteSpace: 'pre-wrap', maxHeight: 180, marginTop: 6 }}>{`${tool}\n\n${argsText}`}</pre>
            </details>
          )
        )}
      </div>

      {!inline && (
        <div
          style={{
            height: 1.5,
            borderRadius: 2,
            background: 'var(--panel-bg-active)',
            overflow: 'hidden',
            marginBottom: 10,
          }}
        >
          <div
            style={{
              height: '100%',
              width: `${(Math.max(remaining, 0) / COUNTDOWN_SECONDS) * 100}%`,
              background: accent,
              opacity: inspecting ? 0.45 : riskLevel !== 'high' ? 0.62 : 1,
              transition: 'width 1s linear, opacity 0.2s ease',
            }}
          />
        </div>
      )}

      {submissionError && <div role="alert" style={{ color: 'var(--panel-danger)', marginBottom: 8 }}>{submissionError}</div>}
      <div className="consent-actions">
        <button
          type="button"
          onClick={() => respond('deny')}
        >
          {t('tool_confirm.deny')}{inline && <kbd style={kbdStyle}>Alt+N</kbd>}
        </button>
        <button
          type="button"
          className={allowAlwaysScope === 'task' ? undefined : 'consent-primary'}
          onClick={() => respond('allow_once')}
        >
          {onceLabel}{inline && <kbd style={kbdStyle}>Alt+Y</kbd>}
        </button>
        {allowRepeat && <button
          type="button"
          className={allowAlwaysScope === 'task' ? 'consent-primary' : undefined}
          onClick={() => respond('allow_always')}
        >
          {alwaysLabel}{inline && <kbd style={kbdStyle}>Alt+A</kbd>}
        </button>}
      </div>
    </div>
  );
};

export default ConfirmToast;
