import '../../../styles/desktopGlass.css';
import React from 'react';
import { useTranslation } from 'react-i18next';
import {
  desktopExpectLabel,
  formatSanitizedDesktopArgs,
  parseDesktopToolResult,
  visualSummary,
  canvasSummary,
  type ParsedDesktopReceipt,
} from '../../../utils/desktopToolFormat';
import './DesktopToolCard.css';

interface DesktopToolCardProps {
  name: string;
  argumentsJson: string;
  result?: string;
}

const DiffBlock: React.FC<{ diff: string; title: string; defaultOpen?: boolean }> = ({
  diff,
  title,
  defaultOpen = false,
}) => {
  if (!diff.trim()) return null;
  const lines = diff.split('\n');
  return (
    <details className="dtc-section" open={defaultOpen}>
      <summary>{title}</summary>
      <div className="dtc-diff">
        {lines.map((line, i) => {
          const cls = line.startsWith('+')
            ? 'dtc-diff-add'
            : line.startsWith('-')
              ? 'dtc-diff-del'
              : '';
          return (
            <div key={i} className={cls}>
              {line}
            </div>
          );
        })}
      </div>
    </details>
  );
};

export const DesktopToolCard: React.FC<DesktopToolCardProps> = ({
  name,
  argumentsJson,
  result,
}) => {
  const { t } = useTranslation();
  const parsed: ParsedDesktopReceipt | null = parseDesktopToolResult(name, result);

  if (!parsed) {
    // Still running or non-standard error payload: show sanitized args + raw result cleanly.
    let sanitized = argumentsJson;
    try {
      const obj = JSON.parse(argumentsJson);
      sanitized = formatSanitizedDesktopArgs(obj) || argumentsJson;
    } catch {
      // Keep original text if not JSON
    }
    return (
      <div className="dtc-card vivian-glass">
        {sanitized && <pre className="dtc-tree">{sanitized}</pre>}
        {result && <pre className="dtc-tree">{result}</pre>}
      </div>
    );
  }

  return (
    <div className="dtc-card vivian-glass">
      {parsed.kind === 'computer_plan' && (
        <>
          <div className="dtc-header-chips">
            <span className={`dtc-chip ${parsed.background ? 'dtc-chip-bg' : ''}`}>
              {parsed.background
                ? t('tool_confirm.desktop_mode_bg', { defaultValue: '后台免抢焦' })
                : t('tool_confirm.desktop_mode_fg', { defaultValue: '前台窗口' })}
            </span>
            {parsed.observationTitle && (
              <span className="dtc-chip">{parsed.observationTitle.slice(0, 32)}</span>
            )}
            <span className="dtc-chip">
              {parsed.stepsRun}/{parsed.stepsTotal}
            </span>
            {parsed.goalVerified ? (
              <span className="dtc-chip dtc-chip-ok">
                ✓ {t('mind_inspector.desktop_goal_verified', { defaultValue: '已核验完成' })}
              </span>
            ) : parsed.finalCheckFailed ? (
              <span className="dtc-chip dtc-chip-warn">
                {t('mind_inspector.desktop_final_failed', { defaultValue: '最终状态未核实' })}
              </span>
            ) : parsed.planCompleted ? (
              <span className="dtc-chip dtc-chip-ok">
                {t('mind_inspector.desktop_plan_done', { defaultValue: '步骤已完成' })}
              </span>
            ) : (
              <span className="dtc-chip dtc-chip-err">
                {parsed.repeatBlocked
                  ? t('mind_inspector.desktop_repeat_blocked', { defaultValue: '已拦截重复操作' })
                  : t('mind_inspector.code_tool_failed', { defaultValue: '✕ 失败' })}
              </span>
            )}
          </div>

          {parsed.stopReason && (
            <div className="dtc-banner dtc-banner-err">{parsed.stopReason}</div>
          )}
          {parsed.inputEchoWarning && (
            <div className="dtc-banner dtc-banner-warn">{parsed.inputEchoWarning}</div>
          )}

          {parsed.stepResults.length > 0 && (
            <ol className="dtc-timeline">
              {parsed.stepResults.map((step) => {
                const expectStr = desktopExpectLabel(step.expect, t);
                return (
                  <li key={step.step} className={`dtc-step${step.ok ? '' : ' is-fail'}`}>
                    <span className={`dtc-step-dot ${step.ok ? 'ok' : 'fail'}`}>
                      {step.ok ? '✓' : '×'}
                    </span>
                    <div className="dtc-step-body">
                      <div className="dtc-step-head">
                        <span className="dtc-step-title">
                          {step.step}. {step.title}
                        </span>
                        {expectStr && <span className="dtc-chip">{expectStr}</span>}
                        {step.alreadySet && (
                          <span className="dtc-chip">{t('mind_inspector.desktop_already_set', { defaultValue: '状态已满足，未切换' })}</span>
                        )}
                        {typeof step.elapsedMs === 'number' && <span className="dtc-step-sub">{step.elapsedMs + " ms"}</span>}
                        {step.modal_dialog && (
                          <span className="dtc-chip dtc-chip-warn">
                            {t('mind_inspector.desktop_modal_popup', { defaultValue: '弹出模态框' })}
                          </span>
                        )}
                      </div>
                      {step.detail && <div className="dtc-step-sub">{step.detail}</div>}
                      {step.error && <div className="dtc-step-err">{step.error}</div>}
                      {step.seen_instead && step.seen_instead.length > 0 && (
                        <div className="dtc-seen">
                          <span className="dtc-step-sub">
                            {t('mind_inspector.desktop_seen_instead', { defaultValue: '实际看到' })}:
                          </span>
                          {step.seen_instead.slice(0, 4).map((item, idx) => (
                            <code key={idx}>{item}</code>
                          ))}
                        </div>
                      )}
                    </div>
                  </li>
                );
              })}
            </ol>
          )}

          {parsed.accessibilityDiff && (
            <DiffBlock
              diff={parsed.accessibilityDiff}
              title={t('mind_inspector.desktop_diff_title', { defaultValue: '控件树变化' })}
              defaultOpen={!parsed.planCompleted}
            />
          )}
        </>
      )}

      {parsed.kind === 'computer_action' && (
        <>
          <div className="dtc-header-chips">
            <span className={`dtc-chip ${parsed.background ? 'dtc-chip-bg' : ''}`}>
              {parsed.background
                ? t('tool_confirm.desktop_mode_bg', { defaultValue: '后台免抢焦' })
                : t('tool_confirm.desktop_mode_fg', { defaultValue: '前台窗口' })}
            </span>
            {parsed.delivery && (
              <span className={parsed.delivery === 'window_message' && !parsed.regionChanged ? 'dtc-chip dtc-chip-warn' : 'dtc-chip'}>
                {canvasSummary(parsed, t)}
              </span>
            )}
            {parsed.uiaMethod && (
              <span className="dtc-chip">
                {parsed.uiaMethod === 'already_set'
                  ? t('mind_inspector.desktop_already_set', { defaultValue: '状态已满足，未切换' })
                  : 'UIA:' + parsed.uiaMethod}
              </span>
            )}
            {parsed.observationTitle && (
              <span className="dtc-chip">{parsed.observationTitle.slice(0, 32)}</span>
            )}
            {parsed.imageChanged && (
              <span className="dtc-chip dtc-chip-ok">
                {t('mind_inspector.desktop_image_changed', { defaultValue: '画面变化' })}
              </span>
            )}
            {parsed.controlsChanged && (
              <span className="dtc-chip dtc-chip-ok">
                {t('mind_inspector.desktop_controls_changed', { defaultValue: '控件变化' })}
              </span>
            )}
            {parsed.dialogsChanged && (
              <span className="dtc-chip dtc-chip-warn">
                {t('mind_inspector.desktop_dialogs_changed', { defaultValue: '弹窗变化' })}
              </span>
            )}
            {parsed.verificationPassed === true && (
              <span className="dtc-chip dtc-chip-ok">
                ✓ {t('mind_inspector.desktop_verified_ok', { defaultValue: '后置核验通过' })}
              </span>
            )}
            {parsed.verificationPassed === false && (
              <span className="dtc-chip dtc-chip-err">
                × {t('mind_inspector.desktop_verified_fail', { defaultValue: '后置核验未通过' })}
              </span>
            )}
          </div>
          {parsed.observationError && (
            <div className="dtc-banner dtc-banner-warn">{parsed.observationError}</div>
          )}
          {parsed.accessibilityDiff && (
            <DiffBlock
              diff={parsed.accessibilityDiff}
              title={t('mind_inspector.desktop_diff_title', { defaultValue: '控件树变化' })}
            />
          )}
        </>
      )}

      {parsed.kind === 'computer_state' && (
        <>
          <div className="dtc-header-chips">
            {parsed.visual && <span className="dtc-chip">{visualSummary(parsed.visual, t)}</span>}
            {parsed.window?.title && (
              <span className="dtc-chip">{parsed.window.title.slice(0, 36)}</span>
            )}
            {typeof parsed.window?.pid === 'number' && (
              <span className="dtc-chip">PID #{parsed.window.pid}</span>
            )}
            {typeof parsed.treeControls === 'number' && (
              <span className="dtc-chip">
                {t('mind_inspector.desktop_controls_count', {
                  n: parsed.treeControls,
                  defaultValue: `${parsed.treeControls} 个控件`,
                })}
              </span>
            )}
            {typeof parsed.windowsCount === 'number' && (
              <span className="dtc-chip">
                {t('mind_inspector.desktop_windows_count', {
                  n: parsed.windowsCount,
                  defaultValue: `${parsed.windowsCount} 个窗口`,
                })}
              </span>
            )}
            {typeof parsed.applicationsCount === 'number' && (
              <span className="dtc-chip">
                {t('mind_inspector.desktop_apps_count', {
                  n: parsed.applicationsCount,
                  defaultValue: `${parsed.applicationsCount} 个应用`,
                })}
              </span>
            )}
            {parsed.waitMatched === true && (
              <span className="dtc-chip dtc-chip-ok">
                ✓ {t('mind_inspector.desktop_until_matched', { defaultValue: '等待条件已满足' })}
                {typeof parsed.waitedMs === 'number' ? ` (${parsed.waitedMs}ms)` : ''}
              </span>
            )}
            {parsed.waitMatched === false && (
              <span className="dtc-chip dtc-chip-warn">
                {t('mind_inspector.desktop_until_timeout', { defaultValue: '等待条件未满足' })}
              </span>
            )}
          </div>
          {parsed.windowTitles && parsed.windowTitles.length > 0 && (
            <div className="dtc-win-list">
              {parsed.windowTitles.map((title, i) => (
                <span key={i} className="dtc-chip">
                  {title.slice(0, 28)}
                </span>
              ))}
            </div>
          )}
          {parsed.captureError && (
            <div className="dtc-banner dtc-banner-warn">{parsed.captureError}</div>
          )}
          {parsed.accessibilityError && (
            <div className="dtc-banner dtc-banner-err">{parsed.accessibilityError}</div>
          )}
          {parsed.accessibilityDiff && (
            <DiffBlock
              diff={parsed.accessibilityDiff}
              title={t('mind_inspector.desktop_diff_title', { defaultValue: '控件树变化' })}
            />
          )}
          {parsed.tree && (
            <details className="dtc-section">
              <summary>{t('mind_inspector.desktop_tree_title', { defaultValue: '紧凑控件树' })}</summary>
              <pre className="dtc-tree">{parsed.tree}</pre>
            </details>
          )}
        </>
      )}

      {result && (
        <details className="dtc-section">
          <summary>{t('mind_inspector.desktop_raw_details', { defaultValue: '查看原始回执' })}</summary>
          <pre className="dtc-tree">{result.slice(0, 4000)}</pre>
        </details>
      )}
    </div>
  );
};

export default DesktopToolCard;
