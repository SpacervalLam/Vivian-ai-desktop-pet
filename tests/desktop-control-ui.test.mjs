import assert from 'node:assert/strict';
import { build } from 'esbuild';

async function loadModule(entryPoint, extraStubs = {}) {
  const bundle = await build({
    entryPoints: [entryPoint],
    bundle: true,
    write: false,
    platform: 'node',
    format: 'esm',
    jsx: 'automatic',
    loader: { '.css': 'empty' },
    plugins: [
      {
        name: 'ui-unit-fixtures',
        setup(b) {
          b.onResolve({ filter: /^react$|^react\/jsx-runtime$/ }, (a) => ({
            path: a.path,
            namespace: 'react-stub',
          }));
          b.onLoad({ filter: /.*/, namespace: 'react-stub' }, (a) => ({
            contents:
              a.path === 'react'
                ? `
                  export default {};
                  export const useState = (init) => [typeof init === 'function' ? init() : init, () => {}];
                  export const useEffect = () => {};
                  export const useRef = (v) => ({ current: v });
                  export const useCallback = (fn) => fn;
                `
                : `export const jsx = (type, props) => ({ type, props }); export const jsxs = jsx; export const Fragment = 'fragment';`,
          }));
          b.onResolve({ filter: /^@tauri-apps\/api\// }, (a) => ({
            path: a.path,
            namespace: 'tauri-stub',
          }));
          b.onLoad({ filter: /.*/, namespace: 'tauri-stub' }, () => ({
            contents: `export const invoke = async () => true; export const emit = async () => {};`,
          }));
          b.onResolve({ filter: /^react-i18next$/ }, (a) => ({
            path: a.path,
            namespace: 'i18n-stub',
          }));
          b.onLoad({ filter: /.*/, namespace: 'i18n-stub' }, () => ({
            contents: `
              export const useTranslation = () => ({
                t: (key, opts) => {
                  let text = opts?.defaultValue ?? key;
                  if (opts && typeof text === 'string') {
                    for (const [k, v] of Object.entries(opts)) {
                      if (k !== 'defaultValue') text = text.replaceAll('{{' + k + '}}', String(v));
                    }
                  }
                  return text;
                },
                i18n: { language: 'zh-CN' },
              });
            `,
          }));
          for (const [pattern, contents] of Object.entries(extraStubs)) {
            b.onResolve({ filter: new RegExp(pattern) }, (a) => ({
              path: a.path,
              namespace: `extra-${pattern}`,
            }));
            b.onLoad({ filter: /.*/, namespace: `extra-${pattern}` }, () => ({ contents }));
          }
        },
      },
    ],
  });
  return import(`data:text/javascript;base64,${Buffer.from(bundle.outputFiles[0].text).toString('base64')}`);
}

const renderText = (node) => {
  if (node == null || typeof node === 'boolean') return '';
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (Array.isArray(node)) return node.map(renderText).join(' ');
  if (typeof node === 'object') {
    if (typeof node.type === 'function') return renderText(node.type(node.props ?? {}));
    return renderText(node.props?.children);
  }
  return '';
};

const t = (_key, opts) => {
  let out = opts?.defaultValue ?? _key;
  if (opts && typeof out === 'string') {
    for (const [k, v] of Object.entries(opts)) {
      if (k !== 'defaultValue') out = out.replaceAll(`{{${k}}}`, String(v));
    }
  }
  return out;
};

// 1. Test desktopToolFormat pure helpers & redaction invariants
const fmt = await loadModule('src/utils/desktopToolFormat.ts');

const planArgs = {
  window: { id: 1001, pid: 4242 },
  screenshot_id: '12345678-aaaa-bbbb-cccc-999988887777',
  background: true,
  done: true,
  steps: [
    {
      kind: 'set_value',
      title: '填写搜索关键词',
      element_index: 3,
      label: '搜索框',
      text: 'top-secret-password-999',
      expect: { kind: 'none' },
    },
    {
      kind: 'click',
      title: '提交查询',
      element_index: 5,
      label: '搜索',
      risky: true,
      expect: { kind: 'tree_text', text: '共找到 12 条' },
    },
  ],
};

const sanitizedStr = fmt.formatSanitizedDesktopArgs(planArgs);
assert.ok(!sanitizedStr.includes('top-secret-password-999'), 'typed text must never appear in sanitized args');
assert.ok(sanitizedStr.includes('••• (23)'), 'masked length indicator must be shown');
assert.ok(sanitizedStr.includes('123456…7777'), 'long screenshot_id should be shortened');

const targetDesc = fmt.describeStepTarget(planArgs.steps[0], t);
assert.ok(targetDesc.includes('搜索框'));
assert.ok(!targetDesc.includes('top-secret-password-999'));

const argSummary = fmt.formatDesktopArgSummary('computer_plan', JSON.stringify(planArgs), t);
assert.ok(argSummary.includes('后台') && argSummary.includes('2 步') && argSummary.includes('填写搜索关键词'));

const planResultJson = JSON.stringify({
  window: { id: 1001, pid: 4242 },
  plan_completed: true,
  operation_completed: true,
  goal_verified: true,
  background: true,
  steps_run: 2,
  steps_total: 2,
  step_results: [
    { step: 1, title: '填写搜索关键词', ok: true, expect: 'none' },
    { step: 2, title: '提交查询', ok: true, expect: 'tree_text', text: '共找到 12 条' },
  ],
  accessibility_diff: '+ text "共找到 12 条"\n- text "空结果"',
  observation: { success: true, data: { window: { title: '浏览器' }, accessibility: { elements_count: 42 } } },
});
const resSummary = fmt.formatDesktopResultSummary('computer_plan', planResultJson, t);
assert.ok(resSummary.includes('2/2') && resSummary.includes('已核验完成'));

// 2. Test ConfirmToast rendering for computer_plan & computer_action
const { default: ConfirmToast } = await loadModule('src/components/ConfirmToast.tsx');
const observe = (extra) => renderText(ConfirmToast({
  requestId: 5, tool: 'computer_state', reason: 'read window', riskLevel: 'medium',
  allowAlwaysScope: 'session', onDone() {},
  args: { action: 'observe', window: { pid: 10, id: 20 }, ...extra },
}));
const inspect = observe({ query: 'private-query', until_text: 'private-text' });
assert.doesNotMatch(inspect, /private-query|private-text/);
assert.match(inspect, /tool_confirm.session_observe/);
assert.doesNotMatch(inspect, /tool_confirm.local_model_hint/);
assert.match(observe({ include_screenshot: false }), /tool_confirm.session_observe_text/);
const locate = observe({ locate: { target: 'private-caption', region: [10, 20, 50, 60] } });
assert.match(locate, /tool_confirm.session_locate/);
assert.match(locate, /tool_confirm.local_model_hint/);
assert.doesNotMatch(locate, /private-caption/);
assert.doesNotMatch(observe({ locate: { color: '#ffff00' } }), /tool_confirm.local_model_hint/);

const planTree = ConfirmToast({
  requestId: 77,
  tool: 'computer_plan',
  reason: '将在目标窗口（进程 4242）后台执行 2 步桌面计划',
  riskLevel: 'high',
  allowAlwaysScope: 'once',
  charId: 'vivian',
  args: planArgs,
  inline: true,
  onDone: () => {},
});
const planRendered = renderText(planTree);
assert.ok(planRendered.includes('审阅桌面操作计划'));
assert.ok(planRendered.includes('后台免抢焦'));
assert.ok(planRendered.includes('进程 #4242'));
assert.ok(planRendered.includes('填写搜索关键词'));
assert.ok(planRendered.includes('提交查询'));
assert.ok(planRendered.includes('高风险'));
assert.ok(planRendered.includes('核验文本「共找到 12 条」'));
assert.ok(planRendered.includes('Esc×2'));
assert.ok(!planRendered.includes('top-secret-password-999'), 'ConfirmToast must never render raw typed text');

const actionTree = ConfirmToast({
  requestId: 78,
  tool: 'computer_action',
  reason: '将在目标窗口（进程 123）输入文字控件 #4',
  riskLevel: 'high',
  allowAlwaysScope: 'once',
  args: {
    action: 'type',
    window: { id: 1, pid: 123 },
    element_index: 4,
    label: '密码框',
    text: 'my-private-pin',
    observe_after: true,
  },
  inline: true,
  onDone: () => {},
});
const actionRendered = renderText(actionTree);
assert.ok(actionRendered.includes('确认桌面操作'));
assert.doesNotMatch(actionRendered, /tool_confirm.allow_task|tool_confirm.allow_session/);
const taskTree = ConfirmToast({
  requestId: 79, tool: 'computer_action', reason: 'click', riskLevel: 'medium',
  allowAlwaysScope: 'task', args: { action: 'click', window: { id: 1, pid: 123 }, x: 60, y: 40, background: true },
  onDone() {},
});
const taskRendered = renderText(taskTree);
assert.match(taskRendered, /tool_confirm.allow_task/);
assert.match(taskRendered, /tool_confirm.task_input_hint/);
assert.doesNotMatch(taskRendered, /tool_confirm.single_input_hint|tool_confirm.allow_session/);
const primaryButton = (node) => Array.isArray(node)
  ? node.map(primaryButton).find(Boolean)
  : node?.type === 'button' && node.props.className === 'consent-primary'
    ? renderText(node)
    : node?.props?.children && primaryButton(node.props.children);
assert.match(primaryButton(taskTree), /tool_confirm.allow_task/);
assert.match(primaryButton(actionTree), /tool_confirm.allow_once/);
assert.ok(actionRendered.includes('密码框'));
assert.ok(actionRendered.includes('操作后观察'));
assert.ok(!actionRendered.includes('my-private-pin'), 'computer_action ConfirmToast must never render raw typed text');

// 3. Test DesktopToolCard rendering for plan failure + seen_instead + diff
const { default: DesktopToolCard } = await loadModule('src/components/mind-inspector/pages/DesktopToolCard.tsx');
const failedPlanJson = JSON.stringify({
  window: { id: 1001, pid: 4242 },
  plan_completed: false,
  goal_verified: false,
  background: false,
  steps_run: 2,
  steps_total: 3,
  stop_reason: 'step 2: expected text 84 did not appear',
  input_echo_warning: 'Final tree_text matched typed input',
  step_results: [
    { step: 1, title: '点击 7', ok: true, expect: 'none' },
    { step: 2, title: '点击 =', ok: false, expect: 'tree_text', seen_instead: ['text "12"'], modal_dialog: true },
  ],
  accessibility_diff: '+ text "12"\n- text "0"',
});
const cardTree = DesktopToolCard({
  name: 'computer_plan',
  argumentsJson: JSON.stringify(planArgs),
  result: failedPlanJson,
});
const cardRendered = renderText(cardTree);
assert.ok(cardRendered.includes('step 2: expected text 84 did not appear'));
assert.ok(cardRendered.includes('弹出模态框'));
assert.ok(cardRendered.includes('text "12"'));
assert.ok(cardRendered.includes('+ text "12"'));
assert.ok(cardRendered.includes('- text "0"'));

const waited = JSON.stringify({
  window: { id: 1001, pid: 4242 }, until_control_matched: true, until_control_waited_ms: 315,
});
const stateCard = renderText(DesktopToolCard({ name: 'computer_state', argumentsJson: '{}', result: waited }));
assert.ok(stateCard.includes('等待条件已满足') && stateCard.includes('315ms'));
const visualCard = (found) => renderText(DesktopToolCard({
  name: 'computer_state', argumentsJson: JSON.stringify({ locate: { target: 'private-caption' } }),
  result: JSON.stringify({ window: { id: 1001, pid: 4242 }, method: 'gui_actor_2b', found, x: 78, y: 93, model_ms: 187 }),
}));
assert.ok(visualCard(true).includes('GUI-Actor 2B · 候选点 (78, 93) · 187 ms'));
assert.ok(!visualCard(true).includes('private-caption'));
assert.ok(visualCard(false).includes('无可靠候选点') && !visualCard(false).includes('78, 93'));
const repeated = renderText(DesktopToolCard({
  name: 'computer_state', argumentsJson: '{}',
  result: JSON.stringify({ window: { id: 1001, pid: 4242 }, method: 'gui_actor_2b', found: true,
    x: 78, y: 93, reused: true, model_ms: 0, timing_ms: { total: 152 } }),
}));
assert.ok(repeated.includes('画面一致，复用定位 · 152 ms'));
const canvasReceipt = (action) => renderText(DesktopToolCard({
  name: 'computer_action', argumentsJson: '{}', result: JSON.stringify({
    operation_completed: false, action_result: { background: true, ...action }
  }),
}));
assert.ok(canvasReceipt({ delivery:'virtual_pointer', visible:true }).includes('仅显示虚拟指针'));
assert.ok(canvasReceipt({ delivery:'window_message', region_changed:true }).includes('后台操作后局部画面变化'));
assert.ok(canvasReceipt({ delivery:'window_message', region_changed:null }).includes('已发送一次，未确认响应'));
const settled = JSON.stringify({
  plan_completed: true, goal_verified: false,
  step_results: [{ step: 1, title: '选项', ok: true, already_set: true, elapsed_ms: 38 }],
  observation: { data: { final_check: { passed: false } } },
});
const settledCard = renderText(DesktopToolCard({ name: 'computer_plan', argumentsJson: '{}', result: settled }));
assert.ok(settledCard.includes('状态已满足，未切换') && settledCard.includes('38 ms'));
assert.ok(settledCard.includes('最终状态未核实') && !settledCard.includes('已核验完成'));
assert.ok(!fmt.formatSanitizedDesktopArgs({ until_control: { expected: 'private-value' } }).includes('private-value'));

console.log('Desktop control UI: redaction, ConfirmToast cards, and DesktopToolCard passed.');
