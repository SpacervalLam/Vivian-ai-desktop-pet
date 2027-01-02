/**
 * Pure formatting, parsing, and redaction helpers for native desktop tools
 * (`computer_plan`, `computer_action`, `computer_state`).
 *
 * Security invariant: typed `text` payloads are ALWAYS masked (`•••`) in
 * confirmation previews and tool summaries so sensitive input never echoes on
 * screen or in screenshots.
 */

export interface DesktopWindowRef {
  id?: number;
  pid?: number;
  title?: string;
  minimized?: boolean;
  cloaked?: boolean;
  on_screen?: boolean;
  foreground?: boolean;
}

export interface DesktopPlanExpect {
  kind?: 'none' | 'tree_text' | 'control' | 'screen_change' | 'region_change' | string;
  text?: string;
  property?: string;
  automation_id?: string;
  expected?: unknown;
  contains?: boolean;
}

export interface DesktopPlanStepArgs {
  kind?: string;
  title?: string;
  element_index?: number;
  label?: string;
  x?: number;
  y?: number;
  button?: string;
  text?: string;
  keys?: string;
  scroll_steps?: number;
  horizontal?: boolean;
  secondary_action?: string;
  seconds?: number;
  risky?: boolean;
  expect?: DesktopPlanExpect;
}

export interface DesktopPlanArgs {
  window?: DesktopWindowRef;
  screenshot_id?: string;
  background?: boolean;
  include_text?: boolean;
  include_screenshot?: boolean;
  done?: boolean;
  summary?: string;
  steps: DesktopPlanStepArgs[];
}

export interface DesktopActionArgs {
  action?: string;
  window?: DesktopWindowRef;
  screenshot_id?: string;
  element_index?: number;
  label?: string;
  x?: number;
  y?: number;
  to_x?: number;
  to_y?: number;
  button?: string;
  keys?: string;
  text?: string;
  steps?: number;
  horizontal?: boolean;
  secondary_action?: string;
  background?: boolean;
  observe_after?: boolean;
  verify?: DesktopPlanExpect;
}

export interface DesktopStepReceipt {
  step: number;
  title: string;
  ok: boolean;
  expect?: string;
  text?: string;
  error?: string;
  detail?: string;
  outcome?: string;
  changed_pixels?: number;
  modal_dialog?: boolean;
  alreadySet?: boolean;
  elapsedMs?: number;
  seen_instead?: string[];
  verification?: { passed?: boolean; reason?: string; actual?: unknown; expected?: unknown };
}

export interface DesktopPlanReceipt {
  kind: 'computer_plan';
  window?: DesktopWindowRef;
  planCompleted: boolean;
  goalVerified: boolean;
  finalCheckFailed?: boolean;
  background: boolean;
  stepsRun: number;
  stepsTotal: number;
  stepResults: DesktopStepReceipt[];
  pressedChanged: boolean;
  pressedRisky: boolean;
  repeatBlocked: boolean;
  stopReason?: string;
  inputEchoWarning?: string;
  summary?: string;
  nextStep?: string;
  accessibilityDiff?: string;
  observationTitle?: string;
  observationControlsCount?: number;
  observationError?: string;
}

export interface DesktopActionReceipt {
  kind: 'computer_action';
  delivery?: 'window_message' | 'virtual_pointer';
  regionChanged?: boolean;
  pointerVisible?: boolean;
  window?: DesktopWindowRef;
  operationCompleted: boolean;
  background: boolean;
  uiaMethod?: string;
  repeatBlocked: boolean;
  change?: 'changed' | 'unchanged' | 'unknown' | string;
  imageChanged?: boolean;
  controlsChanged?: boolean;
  dialogsChanged?: boolean;
  verificationPassed?: boolean;
  verificationReason?: string;
  nextStep?: string;
  accessibilityDiff?: string;
  observationTitle?: string;
  observationError?: string;
}

export interface DesktopStateReceipt {
  kind: 'computer_state';
  visual?: { method: 'gui_actor_2b' | 'color'; point?: [number, number]; elapsed?: number; reused?: boolean };
  window?: DesktopWindowRef;
  windowsCount?: number;
  windowTitles?: string[];
  applicationsCount?: number;
  tree?: string;
  treeControls?: number;
  treeFiltered?: boolean;
  treeTruncated?: boolean;
  accessibilityDiff?: string;
  waitMatched?: boolean;
  untilTextOnlyInTyped?: boolean;
  waitedMs?: number;
  captureError?: string;
  accessibilityError?: string;
}

export type ParsedDesktopReceipt =
  | DesktopPlanReceipt
  | DesktopActionReceipt
  | DesktopStateReceipt;

type Translate = (key: string, opts?: Record<string, unknown>) => string;

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function tryParseJson(raw: string | undefined): Record<string, unknown> | null {
  if (!raw || !raw.trim()) return null;
  try {
    return asRecord(JSON.parse(raw));
  } catch {
    return null;
  }
}

function unwrapPayload(obj: Record<string, unknown>): Record<string, unknown> {
  const inner = asRecord(obj.data);
  if (inner && ('window' in inner || 'windows' in inner || 'applications' in inner || 'plan_completed' in inner || 'operation_completed' in inner)) {
    return inner;
  }
  return obj;
}

export function isDesktopTool(name: string): boolean {
  return name === 'computer_plan' || name === 'computer_action' || name === 'computer_state';
}

export function parseDesktopPlanArgs(args: unknown): DesktopPlanArgs | null {
  const obj = asRecord(args);
  if (!obj || !Array.isArray(obj.steps)) return null;
  const steps = obj.steps
    .map((item) => asRecord(item) as DesktopPlanStepArgs | null)
    .filter((item): item is DesktopPlanStepArgs => item !== null);
  return {
    window: asRecord(obj.window) as DesktopWindowRef | undefined,
    screenshot_id: typeof obj.screenshot_id === 'string' ? obj.screenshot_id : undefined,
    background: obj.background === true,
    include_text: typeof obj.include_text === 'boolean' ? obj.include_text : undefined,
    include_screenshot: typeof obj.include_screenshot === 'boolean' ? obj.include_screenshot : undefined,
    done: obj.done === true,
    summary: typeof obj.summary === 'string' ? obj.summary : undefined,
    steps,
  };
}

export function parseDesktopActionArgs(args: unknown): DesktopActionArgs | null {
  const obj = asRecord(args);
  if (!obj || typeof obj.action !== 'string') return null;
  return obj as unknown as DesktopActionArgs;
}

/** Mask typed `text` and shorten opaque snapshot IDs before displaying raw parameters. */
export function sanitizeDesktopArgs(args: unknown): unknown {
  if (Array.isArray(args)) {
    return args.map((item) => sanitizeDesktopArgs(item));
  }
  const obj = asRecord(args);
  if (!obj) return args;
  const out: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(obj)) {
    if (['text', 'expected', 'target', 'query', 'until_text'].includes(key) && typeof value === 'string') {
      const len = [...value].length;
      out[key] = `••• (${len})`;
    } else if (key === 'screenshot_id' && typeof value === 'string' && value.length > 14) {
      out[key] = `${value.slice(0, 6)}…${value.slice(-4)}`;
    } else {
      out[key] = sanitizeDesktopArgs(value);
    }
  }
  return out;
}

export function formatSanitizedDesktopArgs(args: unknown): string {
  const cleaned = sanitizeDesktopArgs(args);
  const obj = asRecord(cleaned);
  if (!obj) return '';
  return Object.entries(obj)
    .map(([k, v]) => `${k}: ${typeof v === 'string' ? v : JSON.stringify(v, null, 2)}`)
    .join('\n\n');
}

export function desktopStepKindLabel(kind: string | undefined, t: Translate): string {
  const k = (kind || 'action').toLowerCase();
  const fallbackMap: Record<string, string> = {
    click: '点击',
    double_click: '双击',
    type: '输入',
    set_value: '设值',
    key: '按键',
    scroll: '滚动',
    secondary: '控件动作',
    wait: '等待',
    move: '移动',
    drag: '拖拽',
    focus: '聚焦',
  };
  return t(`tool_confirm.desktop_kind_${k}`, { defaultValue: fallbackMap[k] ?? k });
}

export function desktopExpectLabel(expect: DesktopPlanExpect | string | undefined, t: Translate): string {
  if (!expect) return '';
  const kind = typeof expect === 'string' ? expect : expect.kind;
  if (!kind || kind === 'none') return '';
  const fallbackMap: Record<string, string> = {
    tree_text: '核验文本',
    control: '核验控件',
    screen_change: '画面变化',
    region_change: '局部像素',
  };
  const base = t(`tool_confirm.desktop_expect_${kind}`, { defaultValue: fallbackMap[kind] ?? kind });
  if (typeof expect !== 'string' && kind === 'tree_text' && typeof expect.text === 'string' && expect.text.trim()) {
    const snippet = expect.text.trim().slice(0, 18);
    return `${base}「${snippet}${expect.text.trim().length > 18 ? '…' : ''}」`;
  }
  return base;
}

export function describeStepTarget(step: DesktopPlanStepArgs, t: Translate): string {
  if (step.kind === 'wait' && typeof step.seconds === 'number') {
    return `${step.seconds}s`;
  }
  if (step.kind === 'key' && typeof step.keys === 'string' && step.keys.trim()) {
    return step.keys.trim();
  }
  if (step.kind === 'type' || step.kind === 'set_value') {
    const len = typeof step.text === 'string' ? [...step.text].length : 0;
    const masked = t('tool_confirm.desktop_masked_text', { count: len, defaultValue: `文本 · ${len} 字符` });
    if (step.label?.trim()) {
      return `「${step.label.trim().slice(0, 20)}」· ${masked}`;
    }
    if (typeof step.element_index === 'number') {
      return `#${step.element_index} · ${masked}`;
    }
    return masked;
  }
  if (step.label?.trim()) {
    const idx = typeof step.element_index === 'number' ? `#${step.element_index} ` : '';
    return `${idx}「${step.label.trim().slice(0, 22)}」`;
  }
  if (typeof step.element_index === 'number') {
    return `#${step.element_index}`;
  }
  if (typeof step.x === 'number' && typeof step.y === 'number') {
    return `(${step.x}, ${step.y})`;
  }
  return '';
}

export function formatDesktopArgSummary(name: string, argsJson: string, t: Translate): string {
  const obj = tryParseJson(argsJson);
  if (!obj) return '';
  if (name === 'computer_plan') {
    const plan = parseDesktopPlanArgs(obj);
    if (!plan) return '';
    const mode = plan.background ? `${t('tool_confirm.desktop_bg_short', { defaultValue: '后台' })} · ` : '';
    const first = plan.steps[0]?.title?.trim();
    const count = t('mind_inspector.code_tool_group_steps', { n: plan.steps.length, defaultValue: `${plan.steps.length} 步` });
    return first ? `${mode}${count} · ${first.slice(0, 32)}` : `${mode}${count}`;
  }
  if (name === 'computer_action') {
    const act = parseDesktopActionArgs(obj);
    if (!act) return '';
    const mode = act.background ? `${t('tool_confirm.desktop_bg_short', { defaultValue: '后台' })} · ` : '';
    const verb = desktopStepKindLabel(act.action, t);
    if (act.label?.trim()) return `${mode}${verb} 「${act.label.trim().slice(0, 24)}」`;
    if (act.action === 'key' && act.keys) return `${mode}${verb} ${act.keys}`;
    if (typeof act.element_index === 'number') return `${mode}${verb} #${act.element_index}`;
    if (typeof act.x === 'number' && typeof act.y === 'number') return `${mode}${verb} (${act.x}, ${act.y})`;
    return `${mode}${verb}`;
  }
  if (name === 'computer_state') {
    const action = typeof obj.action === 'string' ? obj.action : 'observe';
    if (action === 'observe') {
      const pid = asRecord(obj.window)?.pid;
      if (obj.locate) return [pid && `PID ${pid}`, t('mind_inspector.desktop_locate', { defaultValue: '本地视觉定位' })].filter(Boolean).join(' · ');
      const condition = asRecord(obj.until_control);
      const until = condition ? " · " + t('mind_inspector.desktop_wait_control', { defaultValue: '等待控件状态' })
        : typeof obj.until_text === 'string' && obj.until_text.trim() ? ` · 等待「${obj.until_text.trim().slice(0, 16)}」` : '';
      const q = typeof obj.query === 'string' && obj.query.trim() ? ` · 筛选「${obj.query.trim().slice(0, 14)}」` : '';
      return `${pid ? `PID ${pid}` : 'observe'}${until}${q}`;
    }
    if (action === 'applications' && typeof obj.query === 'string' && obj.query.trim()) {
      return `applications · ${obj.query.trim().slice(0, 24)}`;
    }
    return action;
  }
  return '';
}

export function parseDesktopToolResult(name: string, resultJson: string | undefined): ParsedDesktopReceipt | null {
  const raw = tryParseJson(resultJson);
  if (!raw) return null;
  const d = unwrapPayload(raw);

  if (name === 'computer_plan') {
    if (!('plan_completed' in d) && !Array.isArray(d.step_results)) return null;
    const obs = asRecord(d.observation);
    const obsData = asRecord(obs?.data);
    const obsWin = asRecord(obsData?.window);
    const obsAcc = asRecord(obsData?.accessibility);
    const steps: DesktopStepReceipt[] = Array.isArray(d.step_results)
      ? d.step_results
          .map((item, idx) => {
            const r = asRecord(item);
            if (!r) return null;
            const seen = Array.isArray(r.seen_instead)
              ? r.seen_instead.filter((s): s is string => typeof s === 'string')
              : undefined;
            const ver = asRecord(r.verification);
            return {
              step: typeof r.step === 'number' ? r.step : idx + 1,
              title: typeof r.title === 'string' ? r.title : `#${idx + 1}`,
              ok: r.ok === true,
              expect: typeof r.expect === 'string' ? r.expect : undefined,
              text: typeof r.text === 'string' ? r.text : undefined,
              error: typeof r.error === 'string' ? r.error : undefined,
              detail: typeof r.detail === 'string' ? r.detail : undefined,
              outcome: typeof r.outcome === 'string' ? r.outcome : undefined,
              changed_pixels: typeof r.changed_pixels === 'number' ? r.changed_pixels : undefined,
              modal_dialog: r.modal_dialog === true,
              alreadySet: r.already_set === true,
              elapsedMs: typeof r.elapsed_ms === 'number' ? r.elapsed_ms : undefined,
              seen_instead: seen && seen.length > 0 ? seen : undefined,
              verification: ver ? (ver as DesktopStepReceipt['verification']) : undefined,
            } as DesktopStepReceipt;
          })
          .filter((item): item is DesktopStepReceipt => item !== null)
      : [];
    return {
      kind: 'computer_plan',
      window: asRecord(d.window) as DesktopWindowRef | undefined,
      planCompleted: d.plan_completed === true,
      goalVerified: d.goal_verified === true,
      finalCheckFailed: asRecord(obsData?.final_check)?.passed === false,
      background: d.background === true,
      stepsRun: typeof d.steps_run === 'number' ? d.steps_run : steps.length,
      stepsTotal: typeof d.steps_total === 'number' ? d.steps_total : steps.length,
      stepResults: steps,
      pressedChanged: d.pressed_changed === true,
      pressedRisky: d.pressed_risky === true,
      repeatBlocked: d.repeat_blocked === true,
      stopReason: typeof d.stop_reason === 'string' ? d.stop_reason : undefined,
      inputEchoWarning: typeof d.input_echo_warning === 'string' ? d.input_echo_warning : undefined,
      summary: typeof d.summary === 'string' ? d.summary : undefined,
      nextStep: typeof d.next_step === 'string' ? d.next_step : undefined,
      accessibilityDiff: typeof d.accessibility_diff === 'string' ? d.accessibility_diff : undefined,
      observationTitle: typeof obsWin?.title === 'string' ? obsWin.title : undefined,
      observationControlsCount: typeof obsAcc?.elements_count === 'number'
        ? obsAcc.elements_count
        : typeof obsAcc?.tree_controls === 'number'
          ? obsAcc.tree_controls
          : undefined,
      observationError: typeof obs?.error === 'string' ? obs.error : undefined,
    };
  }

  if (name === 'computer_action') {
    if (!('operation_completed' in d) && !('feedback' in d) && !('repeat_blocked' in d)) return null;
    const fb = asRecord(d.feedback);
    const ver = asRecord(d.verification);
    const obs = asRecord(d.observation);
    const obsData = asRecord(obs?.data);
    const obsWin = asRecord(obsData?.window);
    const actRes = asRecord(d.action_result);
    const delivery = (actRes ?? d).delivery;
    return {
      kind: 'computer_action',
      delivery: delivery === 'window_message' || delivery === 'virtual_pointer' ? delivery : undefined,
      regionChanged: (actRes ?? d).region_changed === true,
      pointerVisible: (actRes ?? d).visible === true,
      window: asRecord(d.window) as DesktopWindowRef | undefined,
      operationCompleted: d.operation_completed === true,
      background: d.background === true || actRes?.background === true,
      uiaMethod: typeof actRes?.uia_method === 'string'
        ? actRes.uia_method
        : typeof d.uia_method === 'string'
          ? d.uia_method
          : undefined,
      repeatBlocked: d.repeat_blocked === true,
      change: typeof fb?.change === 'string' ? fb.change : undefined,
      imageChanged: typeof fb?.window_image_changed === 'boolean' ? fb.window_image_changed : undefined,
      controlsChanged: typeof fb?.controls_changed === 'boolean' ? fb.controls_changed : undefined,
      dialogsChanged: typeof fb?.dialogs_changed === 'boolean' ? fb.dialogs_changed : undefined,
      verificationPassed: typeof ver?.passed === 'boolean' ? ver.passed : undefined,
      verificationReason: typeof ver?.reason === 'string' ? ver.reason : undefined,
      nextStep: typeof d.next_step === 'string' ? d.next_step : undefined,
      accessibilityDiff: typeof obsData?.accessibility_diff === 'string' ? obsData.accessibility_diff : undefined,
      observationTitle: typeof obsWin?.title === 'string' ? obsWin.title : undefined,
      observationError: typeof obs?.error === 'string' ? obs.error : undefined,
    };
  }

  if (name === 'computer_state') {
    if (Array.isArray(d.windows)) {
      const titles = d.windows
        .map((w) => asRecord(w)?.title)
        .filter((s): s is string => typeof s === 'string' && s.trim().length > 0)
        .slice(0, 8);
      return {
        kind: 'computer_state',
        windowsCount: d.windows.length,
        windowTitles: titles,
      };
    }
    if (Array.isArray(d.applications)) {
      return {
        kind: 'computer_state',
        applicationsCount: typeof d.total === 'number' ? d.total : d.applications.length,
      };
    }
    if (d.window || d.accessibility) {
      const acc = asRecord(d.accessibility);
      const matched = d.until_control_matched ?? d.until_text_matched;
      const waited = d.until_control_waited_ms ?? d.until_text_waited_ms;
      const total = asRecord(d.timing_ms)?.total;
      return {
        kind: 'computer_state',
        window: asRecord(d.window) as DesktopWindowRef | undefined,
        visual: typeof d.found === 'boolean' && (d.method === 'gui_actor_2b' || d.method === 'color') ? {
          method: d.method,
          point: d.found && typeof d.x === 'number' && typeof d.y === 'number' ? [d.x, d.y] : undefined,
          elapsed: typeof total === 'number' ? total : typeof d.model_ms === 'number' ? d.model_ms : undefined,
          reused: d.reused === true,
        } : undefined,
        tree: typeof acc?.tree === 'string' ? acc.tree : undefined,
        treeControls: typeof acc?.tree_controls === 'number'
          ? acc.tree_controls
          : typeof acc?.elements_count === 'number'
            ? acc.elements_count
            : undefined,
        treeFiltered: acc?.tree_filtered === true,
        treeTruncated: acc?.tree_truncated === true || acc?.truncated === true,
        accessibilityDiff: typeof d.accessibility_diff === 'string' ? d.accessibility_diff : undefined,
        waitMatched: typeof matched === 'boolean' ? matched : undefined,
        untilTextOnlyInTyped: d.until_text_only_in_typed === true,
        waitedMs: typeof waited === 'number' ? waited : undefined,
        captureError: typeof d.capture_error === 'string' ? d.capture_error : undefined,
        accessibilityError: typeof d.accessibility_error === 'string' ? d.accessibility_error : undefined,
      };
    }
  }
  return null;
}

export function canvasSummary(action: DesktopActionReceipt, t: Translate): string {
  if (action.delivery === 'virtual_pointer') {
    return action.pointerVisible
      ? t('mind_inspector.desktop_pointer_only', { defaultValue: '仅显示虚拟指针' })
      : t('mind_inspector.desktop_pointer_hidden', { defaultValue: '目标被遮挡，未显示指针' });
  }
  if (action.delivery !== 'window_message') return '';
  return action.regionChanged
    ? t('mind_inspector.desktop_canvas_changed', { defaultValue: '后台操作后局部画面变化' })
    : t('mind_inspector.desktop_canvas_unknown', { defaultValue: '已发送一次，未确认响应' });
}

export function visualSummary(visual: NonNullable<DesktopStateReceipt['visual']>, t: Translate): string {
  const method = visual.method === 'color' ? t('mind_inspector.desktop_color', { defaultValue: '色块' }) : 'GUI-Actor 2B';
  const status = visual.point
    ? t('mind_inspector.desktop_candidate', { defaultValue: '候选点' }) + ' (' + visual.point.join(', ') + ')'
    : t('mind_inspector.desktop_no_candidate', { defaultValue: '无可靠候选点' });
  const reuse = visual.reused && t('mind_inspector.desktop_visual_reused', { defaultValue: '画面一致，复用定位' });
  return [method, status, reuse, visual.elapsed != null && `${visual.elapsed} ms`].filter(Boolean).join(' · ');
}

export function formatDesktopResultSummary(
  name: string,
  resultJson: string | undefined,
  t: Translate,
): string {
  const parsed = parseDesktopToolResult(name, resultJson);
  if (!parsed) return '';
  if (parsed.kind === 'computer_plan') {
    if (parsed.repeatBlocked) {
      return t('mind_inspector.desktop_repeat_blocked', { defaultValue: '已拦截重复点击' });
    }
    const base = `${parsed.stepsRun}/${parsed.stepsTotal}`;
    if (parsed.goalVerified) {
      return `${base} · ${t('mind_inspector.desktop_goal_verified', { defaultValue: '已核验完成' })}`;
    }
    if (parsed.pressedRisky) {
      return `${base} · ${t('mind_inspector.desktop_pressed_risky', { defaultValue: '控件突变为高风险已急停' })}`;
    }
    if (parsed.stopReason) {
      return `${base} · ${parsed.stopReason.slice(0, 60)}`;
    }
    if (parsed.finalCheckFailed) {
      return base + ' · ' + t('mind_inspector.desktop_final_failed', { defaultValue: '最终状态未核实' });
    }
    return parsed.planCompleted
      ? `${base} · ${t('mind_inspector.desktop_plan_done', { defaultValue: '步骤已完成' })}`
      : base;
  }
  if (parsed.kind === 'computer_action') {
    if (parsed.delivery) return canvasSummary(parsed, t);
    if (parsed.repeatBlocked) {
      return t('mind_inspector.desktop_repeat_blocked', { defaultValue: '已拦截重复操作' });
    }
    if (parsed.verificationPassed === true) {
      return t('mind_inspector.desktop_verified_ok', { defaultValue: '后置核验通过' });
    }
    if (parsed.verificationPassed === false) {
      return parsed.verificationReason || t('mind_inspector.desktop_verified_fail', { defaultValue: '后置核验未通过' });
    }
    if (parsed.change === 'changed') {
      return t('mind_inspector.desktop_state_changed', { defaultValue: '窗口状态已变化' });
    }
    if (parsed.change === 'unchanged') {
      return t('mind_inspector.desktop_state_unchanged', { defaultValue: '未观察到明显变化' });
    }
    return parsed.background ? t('mind_inspector.desktop_bg_done', { defaultValue: '后台控件已执行' }) : '';
  }
  if (parsed.kind === 'computer_state') {
    if (parsed.visual) return visualSummary(parsed.visual, t);
    if (typeof parsed.windowsCount === 'number') {
      return t('mind_inspector.desktop_windows_count', { n: parsed.windowsCount, defaultValue: `${parsed.windowsCount} 个窗口` });
    }
    if (typeof parsed.applicationsCount === 'number') {
      return t('mind_inspector.desktop_apps_count', { n: parsed.applicationsCount, defaultValue: `${parsed.applicationsCount} 个应用` });
    }
    const parts: string[] = [];
    if (parsed.window?.title) parts.push(parsed.window.title.slice(0, 28));
    if (typeof parsed.treeControls === 'number') {
      parts.push(t('mind_inspector.desktop_controls_count', { n: parsed.treeControls, defaultValue: `${parsed.treeControls} 个控件` }));
    }
    if (parsed.waitMatched === true) {
      parts.push(t('mind_inspector.desktop_until_matched', { defaultValue: '等待条件已满足' }));
    } else if (parsed.waitMatched === false) {
      parts.push(t('mind_inspector.desktop_until_timeout', { defaultValue: '等待条件未满足' }));
    }
    return parts.join(' · ');
  }
  return '';
}
