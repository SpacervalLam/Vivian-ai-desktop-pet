/**
 * 「连点戳烦了 → 立刻生气 + 逃离」的行为验证：跑**真实组件**，在浏览器里量 DOM。
 *
 * 为什么必须端到端：这条链路的两个 bug 都只活在时序里——mousedown 早于 click，
 * 而 click 处理又要等 230ms 的双击判定窗口。单测任何一侧都测不出来，只有把
 * 真实的 mousedown/mouseup/click 事件按真实节奏打进去、再逐帧读舞台姿态才看得见。
 *
 * 断言的口径（都是「用户看到什么」）：
 *   1. 生气脸出现在**连点过程中**，而不是等手停下（回归：原来每一下都从第 0 帧重播）
 *   2. 生气脸**第一遍**里没有一帧闪回待机（回归：mousedown 每一下都把帧序列清回基调）
 *   3. 生气脸**第一遍**里格位在推进、不回头（「卡在第 0 帧」的判据）。
 *      两条都收在 `ANGRY_FIRST_PLAYTHROUGH_MS` 窗内：第一遍播完之后后续点击会把它从头
 *      再切一遍（账本「气头上」2.5s，而位移 0.3~0.9s 早就跑完），那是「又被戳了一下」
 *   4. 生气之后**不再出现转身/走动**：位移只动窗口、不播舞台动作，生气脸因此不会被
 *      盖掉（回归：原来的编排是 `playTurn → beginWalk → playTurnBack`，转身第一格就
 *      把 angry 换成了 turn/walk 的格位）
 *   5. 位移**滑满了全程**：最后一个采样点就是 `planFlee` 抽出的那个落点（弱断言「至少
 *      跑了 320px」抓不住半路掐死——`easeInOutCubic` 前段跑得快，掐死也能盖住大半距离）
 *   6. 对照组：单点一下不生气、窗口一点没动（阈值没被这次改动拆掉）
 *   7. 位移**中途可被按住抢回**：第 7 下按住不放（够 250ms）→ 位移当场停在半路
 *   8. 对照组（场景 D）：**手停不下来**——连点 20 下、按压一路落进位移的时间窗里，
 *      位移仍须滑满全程
 *
 * **每一按都要按住一段真实时长**（`pressMs`，默认 80ms），不能把 mousedown/mouseup
 * 挤在同一拍。这个坑真踩过：两个事件挨着发，「手还按着吗」在整个连点过程里恒为 false，
 * 滑动的逐帧中止条件一次都采样不到 true，于是「真机上每一按都把位移掐死」在验收里
 * 完全隐形——脚本全绿，用户那边窗口一动不动。按压时长是这条链路的一部分。
 *
 * 舞台几何用画布的合成值（`?view=rig_preview`）：横向 0..1280、桌宠在 x=120、
 * 宽 213 → 左侧余量 112px 不够距离下限，只够往右跑，落点落在 [440, 1020]。
 * 预览页没有窗口可移，所以滑动的时间轴照跑、采样点记在 `window.__chibiFleeTrace__`、
 * 计划落点记在 `window.__chibiFleePlan__`（组件里仅有的两处 QA 出口）——「位移还在不在、
 * 停在哪」在浏览器里只能从这里观测。
 *
 * 覆盖不到的一角（如实记着，不假装验过）：
 *   - **拖动会话是后端驱动的**：真手一按就走 `start_window_drag`，后端光标追踪线程每 60ms
 *     用 `SetWindowPos(光标 − 按下那一刻记下的偏移)` 钉一次窗口。那个偏移是位移开始**之前**
 *     采的，于是连点期间每一按都把刚滑出去的距离整段拽回来——这是「窗口一动不动」的
 *     另一半原因。修复是 App 侧「逃离途中先不接拖动，按住够久再补上」，而这段代码在
 *     预览页根本不跑（没有 Tauri），所以这里只能验画布那一半。
 *   - 会话代号那一半（`setExpression('drag')` / `talk` 推进 `sequenceTokenRef`）同理。
 *   这两处只能靠真机探针（`probe-flee.ps1` 采样 `GetWindowRect`）确认。
 *
 * 运行：npm run dev 起 1420 后 `node scripts/check-tap-anger.mjs`
 */

import { spawn, spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const CHROME = 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const DEBUG_PORT = 9333;
// 本机 vite 只监听 ::1（IPv6 回环），所以这里必须走 localhost / [::1]：
// 用 127.0.0.1 会连不上，被外面的 HTTP 代理接走还会返回 502
const DEV_ORIGIN = 'http://[::1]:1420';
const PAGE_URL = `${DEV_ORIGIN}/?view=rig_preview&character=vivian`;

/**
 * 真手按一下左键按住多久（ms）。
 *
 * 事件注入与断言必须共用这一个数：断言里算「这一按落在位移的哪一段」要用它推按压区间，
 * 两边各写一份就会漂移（按下 80ms 却按 120ms 去算窗口）。
 */
const TAP_PRESS_MS = 80;

/**
 * 生气脸「第一遍」的观察窗（ms）。
 *
 * angry 图集整段 1010ms，窗只开到 900ms：连点停不下来时，第一遍播完之后后续点击会把它
 * 从头再切一遍（「气头上」有 2.5s，而位移 0.3~0.9s 早就跑完了）——那是「又被戳了一下」，
 * 不是「卡在第 0 帧」。窗口收在第一遍里，这两种情形才分得开。
 */
const ANGRY_FIRST_PLAYTHROUGH_MS = 900;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// ── 断言工具（与 scripts/toast-dedup.test.ts 同一副面孔）──────────
let failures = 0;
function check(name, actual, expected) {
  const a = JSON.stringify(actual);
  const e = JSON.stringify(expected);
  if (a === e) {
    console.log(`  ok   ${name}`);
  } else {
    failures += 1;
    console.log(`  FAIL ${name}\n       期望 ${e}\n       实际 ${a}`);
  }
}
function checkThat(name, condition, detail) {
  if (condition) {
    console.log(`  ok   ${name}`);
  } else {
    failures += 1;
    console.log(`  FAIL ${name}\n       ${detail}`);
  }
}

// ── CDP 客户端（Node 22 自带 WebSocket，不依赖 puppeteer）────────
async function launchChrome() {
  const profile = mkdtempSync(join(tmpdir(), 'tap-anger-'));
  const child = spawn(
    CHROME,
    [
      '--headless=new',
      `--remote-debugging-port=${DEBUG_PORT}`,
      '--remote-allow-origins=*',
      `--user-data-dir=${profile}`,
      '--no-first-run',
      '--no-default-browser-check',
      '--disable-gpu',
      '--window-size=1280,900',
      // 不关崩溃上报的话，profile 里会留下一个被 Crashpad 映射着的
      // `CrashpadMetrics-active.pma`，进程退光之后仍然 EBUSY、整个 profile 目录删不掉
      // ——每跑一轮就在 %TEMP% 里堆一个几十 MB 的残留目录
      '--disable-crash-reporter',
      '--disable-breakpad',
      // 没有这几条，隐藏页面里的定时器会被节流到 1s：110ms 的连点节奏就没了
      '--disable-background-timer-throttling',
      '--disable-backgrounding-occluded-windows',
      '--disable-renderer-backgrounding',
      'about:blank',
    ],
    { stdio: 'ignore' },
  );
  for (let attempt = 0; attempt < 60; attempt += 1) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${DEBUG_PORT}/json/list`)).json();
      const page = list.find((target) => target.type === 'page');
      if (page?.webSocketDebuggerUrl) return { child, profile, wsUrl: page.webSocketDebuggerUrl };
    } catch {
      /* 还没起来 */
    }
    await sleep(250);
  }
  throw new Error('Chrome 调试端口没起来');
}

async function connect(wsUrl) {
  const socket = new WebSocket(wsUrl);
  await new Promise((resolve, reject) => {
    // 必须带超时：连到一个已经死掉的调试目标时 onopen/onerror 都不来，会**永远**等下去。
    // 跑第二遍时最容易碰上——上一遍的 Chrome 还没退干净，9333 被它占着，新起的那个
    // 压根没绑上端口，而 `/json/list` 照样能从旧浏览器拿到一个已经不响应的 wsUrl。
    const timer = setTimeout(
      () => reject(new Error(`WebSocket 连接超时（${wsUrl}）：多半是上一遍的 Chrome 还没退干净`)),
      10_000,
    );
    socket.onopen = () => {
      clearTimeout(timer);
      resolve();
    };
    socket.onerror = () => {
      clearTimeout(timer);
      reject(new Error('WebSocket 连接失败'));
    };
  });
  let nextId = 0;
  const pending = new Map();
  socket.onmessage = (event) => {
    const message = JSON.parse(event.data);
    const resolve = pending.get(message.id);
    if (resolve) {
      pending.delete(message.id);
      resolve(message);
    }
  };
  const send = (method, params) =>
    new Promise((resolve) => {
      const id = (nextId += 1);
      pending.set(id, resolve);
      socket.send(JSON.stringify({ id, method, params }));
    });
  const evaluate = async (expression) => {
    const reply = await send('Runtime.evaluate', {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (reply.result?.exceptionDetails) {
      throw new Error(
        `页面内脚本抛错：${reply.result.exceptionDetails.exception?.description ?? '未知'}`,
      );
    }
    return reply.result?.result?.value;
  };
  return { send, evaluate, close: () => socket.close() };
}

/**
 * 页面内录制器 + 连点器。
 *
 * 采样用 rAF：生气图集的帧时长是 70~95ms，16ms 一采足够分辨「在推进」和「卡在第 0 帧」。
 * 整个场景在一段脚本里跑完，避免 CDP 往返把点击节奏抖散。
 */
const SCENARIO = ({
  clicks,
  intervalMs,
  tailMs,
  /** 每一下按住多久（ms）。真手按一下 60~120ms，别用 0。 */
  pressMs = 80,
  /** >0 时**最后一下按住不放**这么久（ms）：「戳着戳着改成抓住」的那一下。 */
  holdLastMs = 0,
}) => `(async () => {
  const sprite = document.querySelector('.chibi-pet-sprite');
  const stage = document.querySelector('.chibi-pet-stage');
  if (!sprite || !stage) return { error: '找不到精灵或舞台' };

  // 逃离的位移轨迹由组件写在 window 上（ChibiPetCanvas 的 __chibiFleeTrace__）：
  // 预览页没有窗口可移，这是「真的滑到了落点」唯一的可观测面。每个场景先清空。
  window.__chibiFleeTrace__ = [];
  window.__chibiFleePlan__ = null;

  const samples = [];
  const t0 = performance.now();
  let stop = false;
  const sample = () => {
    const cls = stage.className;
    const pose = (cls.match(/pose-([\\w-]+)/) || [])[1] || '';
    samples.push({
      t: Math.round(performance.now() - t0),
      pose,
      pos: sprite.style.backgroundPosition || '',
      img: (getComputedStyle(sprite).backgroundImage || ''),
    });
    if (!stop) requestAnimationFrame(sample);
  };
  requestAnimationFrame(sample);

  const fire = (type) => sprite.dispatchEvent(new MouseEvent(type, {
    bubbles: true, cancelable: true, view: window, button: 0,
  }));
  const taps = [];
  let hold = null;
  for (let i = 0; i < ${clicks}; i += 1) {
    // 真实的一下点击 = **按住 ${pressMs}ms 再松手**，绝不能把 mousedown/mouseup 挤在同一拍。
    //
    // 这个坑真踩过：两个事件挨着发，pressAliveRef 在整个连点过程里恒为 false，于是滑动
    // 的逐帧中止条件（shouldAbort）一次都采样不到 true，脚本全绿——而真机上每次点击按住
    // 60~120ms，滑动的每一帧都可能采到「人还按着」。按压时长是这条链路的一部分，不能省。
    //
    // 最后一下可以按住不放（holdLastMs）：真人「戳着戳着改成抓住」就是这个形状，而
    // 「按住够久才算抓住」这条阈值也只有在按得够久时才验得到。
    const last = i === ${clicks} - 1;
    const held = last && ${holdLastMs} > 0 ? ${holdLastMs} : ${pressMs};
    await new Promise((r) => setTimeout(r, Math.max(0, ${intervalMs} - ${pressMs})));
    const downAt = Math.round(performance.now() - t0);
    fire('mousedown');
    if (last) hold = { downAt, ms: held };
    if (held > 0) await new Promise((r) => setTimeout(r, held));
    fire('mouseup');
    fire('click');
    taps.push(Math.round(performance.now() - t0));
  }
  const burstEnd = Math.round(performance.now() - t0);

  await new Promise((r) => setTimeout(r, ${tailMs}));
  stop = true;
  return {
    samples,
    taps,
    burstEnd,
    hold,
    trace: (window.__chibiFleeTrace__ || []).map((point) => ({
      x: point.x, y: point.y, t: Math.round(point.t - t0),
    })),
    plan: window.__chibiFleePlan__ || null,
    finalPose: (stage.className.match(/pose-([\\w-]+)/) || [])[1] || '',
  };
})()`;

/**
 * 背景格位 → 帧序号（angry 是 4×3 图集，12 帧按行优先）。
 *
 * 拿它来验「重播」：重播的表现是帧序号**回退**（从 3 掉回 0），而不是「格位不够多」
 * ——末尾那一口气本身就能凑够 12 个格位，光数种类是抓不住重播的。
 */
function frameIndex(position) {
  const [x, y] = String(position)
    .split(' ')
    .map((part) => Number.parseFloat(part));
  if (!Number.isFinite(x) || !Number.isFinite(y)) return -1;
  const col = Math.round((x / 100) * 3);
  const row = Math.round((y / 100) * 2);
  return row * 4 + col;
}

/** 把逐帧采样压成「姿态变化序列」（相邻重复合并） */
function poseTimeline(samples) {
  const out = [];
  for (const sample of samples) {
    if (out.length === 0 || out[out.length - 1].pose !== sample.pose) {
      out.push({ pose: sample.pose, t: sample.t });
    }
  }
  return out;
}

async function main() {
  try {
    await fetch(`${DEV_ORIGIN}/`);
  } catch {
    console.error(`开发服务器没起：先 \`npm run dev\`（端口 1420）再跑本脚本。`);
    process.exit(2);
  }

  const chrome = await launchChrome();
  const cdp = await connect(chrome.wsUrl);
  try {
    await cdp.send('Page.enable');

    /** 重开预览页，并把「精灵已挂上、图集已预取」等到位——每个场景都要一份干净状态。 */
    const reload = async () => {
      await cdp.send('Page.navigate', { url: PAGE_URL });
      for (let attempt = 0; attempt < 80; attempt += 1) {
        await sleep(250);
        if (await cdp.evaluate("!!document.querySelector('.chibi-pet-sprite')")) break;
      }
      await sleep(600); // 让图集预取与首帧渲染落定
    };
    await reload();

    // ── 场景 A：连点 12 下，间隔 110ms（用户戳烦桌宠的真实节奏）────────
    console.log('场景 A：110ms 间隔连点 12 下 → 第 4 下就该点着气头，当场生气并逃跑');
    const run = await cdp.evaluate(SCENARIO({ clicks: 12, intervalMs: 110, tailMs: 3500, pressMs: TAP_PRESS_MS }));
    if (run.error) throw new Error(run.error);
    const timeline = poseTimeline(run.samples);
    if (process.argv.includes('--timeline')) {
      console.log(`       点击落在 ${run.taps.join(', ')}ms（最后一下 ${run.burstEnd}ms 结束）`);
      console.log(
        `       姿态时间线 ${timeline.map((entry) => `${entry.pose}@${entry.t}`).join(' → ')}`,
      );
      console.log(
        `       生气期间帧序号 ${run.samples
          .filter((sample) => sample.pose === 'angry')
          .map((sample) => `${frameIndex(sample.pos)}@${sample.t}`)
          .join(' ')}`,
      );
      const traceHead = run.trace[0];
      const traceTail = run.trace[run.trace.length - 1];
      console.log(
        `       位移轨迹 ${run.trace.length} 点：${
          traceHead ? `${traceHead.x},${traceHead.y}@${traceHead.t}ms` : '（没动）'
        } → ${traceTail ? `${traceTail.x},${traceTail.y}@${traceTail.t}ms` : ''}`,
      );
    }

    const angrySamples = run.samples.filter((sample) => sample.pose === 'angry');
    const angryFirst = angrySamples[0];

    checkThat(
      '生气脸出现在连点过程中（不是等手停下）',
      Boolean(angryFirst) && angryFirst.t < run.taps[run.taps.length - 1],
      `首次生气 t=${angryFirst?.t}ms，最后一下点击 t=${run.taps[run.taps.length - 1]}ms`,
    );
    checkThat(
      '第 4 下就点着（110ms 间隔下 4 下正好攒够 7 分）',
      Boolean(angryFirst) && angryFirst.t <= run.taps[3] + 200,
      `首次生气 t=${angryFirst?.t}ms，第 4 下在 t=${run.taps[3]}ms`,
    );

    // 生气脸的观察窗收在**第一遍**里。
    //
    // angry 图集整段 1010ms，窗口只开到 900ms：连点停不下来的时候，第一遍播完之后后续
    // 的点击会把它**从头再切一遍**（账本的「气头上」有 2.5s，而位移只跑 0.3~0.9s，早就
    // 结束了）——那是「又被戳了一下」，不是「卡在第 0 帧」。不把窗口收进来，这两种情形
    // 就会被混成一条「生气期间」，后者反而变成假红。
    const angryWindow = angryFirst
      ? run.samples.filter(
          (sample) => sample.t >= angryFirst.t && sample.t <= angryFirst.t + ANGRY_FIRST_PLAYTHROUGH_MS,
        )
      : [];
    const idleDuringAnger = angryWindow.filter((sample) => sample.pose !== 'angry');
    check('第一遍生气期间没有一帧闪回别的姿态', idleDuringAnger.length, 0);

    const frames = angryWindow.map((sample) => frameIndex(sample.pos));
    const rewinds = frames.filter((frame, index) => index > 0 && frame < frames[index - 1]);
    check('第一遍生气期间帧序号只前进不回退（没有从头重播）', rewinds.length, 0);
    checkThat(
      '生气期间确实在推进（采到的格位数够多）',
      new Set(frames).size >= 3,
      `只采到 ${new Set(frames).size} 个不同格位：${frames.join(',')}`,
    );
    checkThat(
      '生气用的是 angry 图集（不是回落主图集）',
      angryWindow.every((sample) => sample.img.includes('angry-sheet.webp')),
      `实际 ${angryWindow[0]?.img}`,
    );
    checkThat(
      '图集地址没有残留占位符',
      angryWindow.every((sample) => !sample.img.includes('{')),
      `实际 ${angryWindow[0]?.img}`,
    );

    // ── 逃离：只动窗口，不播舞台动作 ────────────────────────────
    const afterAngry = timeline.filter((entry) => entry.t >= (angryFirst?.t ?? 0));
    const poses = afterAngry.map((entry) => entry.pose);
    checkThat(
      '生气之后不再出现转身/走动（位移不带舞台动作，不会盖掉生气脸）',
      !poses.slice(1).includes('turn') && !poses.slice(1).includes('walk'),
      `生气之后的姿态序列 ${poses.join(' → ')}`,
    );

    const trace = run.trace;
    const firstStep = trace[0];
    const lastStep = trace[trace.length - 1];
    checkThat(
      '真的发生了位移（滑动的时间轴跑过）',
      trace.length >= 24,
      `只记到 ${trace.length} 个采样点`,
    );
    checkThat(
      '从合成几何的起点起滑（x=120, y=60）',
      Boolean(firstStep) && Math.abs(firstStep.x - 120) <= 2 && firstStep.y === 60,
      `首个采样 ${JSON.stringify(firstStep)}`,
    );
    checkThat(
      '落点正好是 planFlee 抽出的那个落点（滑满全程，不是半路停住）',
      Boolean(lastStep) &&
        Boolean(run.plan) &&
        lastStep.x === run.plan.toX &&
        lastStep.y === run.plan.toY,
      `末个采样 ${JSON.stringify(lastStep)}，计划落点 ${JSON.stringify(run.plan)}`,
    );
    checkThat(
      '落点落在 planFlee 的可用区间里（横向 [440,1020]、纵向不动）',
      Boolean(lastStep) && lastStep.x >= 440 && lastStep.x <= 1020 && lastStep.y === 60,
      `落点 ${JSON.stringify(lastStep)}`,
    );
    checkThat(
      '位移跑满了距离下限 320px',
      Boolean(lastStep) && lastStep.x - 120 >= 320,
      `实测 ${lastStep ? lastStep.x - 120 : -1}px`,
    );
    const backwards = trace.filter((point, index) => index > 0 && point.x < trace[index - 1].x);
    check(
      '落点只朝一个方向推进（合成几何下左侧余量不够，方向由 planFlee 定死）',
      backwards.length,
      0,
    );
    const slideMs = lastStep && firstStep ? lastStep.t - firstStep.t : -1;
    checkThat(
      '位移时长就是 planFlee 那条时间轴（采样跨度比它少一步，故留 80ms 容差）',
      Boolean(run.plan) &&
        Math.abs(slideMs - run.plan.durationMs) <= 80 &&
        run.plan.durationMs >= 280 &&
        run.plan.durationMs <= 900,
      `实测 ${slideMs}ms，计划 ${run.plan?.durationMs}ms`,
    );
    // 逃离有**自己的**速度锚点（1.2px/ms），不借避让的 0.6：同样是 600px，避让要 1000ms、
    // 逃离只要 500ms。这条断言就是钉住「比避让快一截」，别让它悄悄退回避让的节奏。
    const fleeSpeed = run.plan ? (run.plan.toX - run.plan.fromX) / run.plan.durationMs : 0;
    checkThat(
      '逃离按自己的冲刺速度走（≥1.1px/ms，比避让的 0.6px/ms 快一截）',
      fleeSpeed >= 1.1,
      `实测 ${fleeSpeed.toFixed(2)}px/ms（${run.plan?.toX - run.plan?.fromX}px / ${run.plan?.durationMs}ms）`,
    );
    const beatMs = firstStep && angryFirst ? firstStep.t - angryFirst.t : -1;
    checkThat(
      '生气脸先亮一拍再起步（先瞪一眼再窜出去，不是同帧就走）',
      beatMs >= 300 && beatMs <= 900,
      `首次位移 ${firstStep?.t}ms、首次生气 ${angryFirst?.t}ms，相差 ${beatMs}ms`,
    );
    checkThat(
      '连点落在逃跑途中也没有把它打断（收尾回到待机；自然眨眼也算）',
      run.finalPose === 'idle' || run.finalPose === 'blink',
      `收尾姿态是 ${run.finalPose}`,
    );

    // ── 场景 B：对照组，单点一下 ────────────────────────────────
    console.log('');
    console.log('场景 B（对照）：只点一下 → 不该生气、窗口一点没动');
    await reload();
    const single = await cdp.evaluate(SCENARIO({ clicks: 1, intervalMs: 110, tailMs: 2500, pressMs: TAP_PRESS_MS }));
    const singlePoses = poseTimeline(single.samples).map((entry) => entry.pose);
    checkThat(
      '单点不出现生气脸',
      !singlePoses.includes('angry'),
      `姿态序列 ${singlePoses.join(' → ')}`,
    );
    checkThat(
      '单点不逃跑（窗口一点没动）',
      single.trace.length === 0 && !singlePoses.includes('turn') && !singlePoses.includes('walk'),
      `位移采样 ${single.trace.length} 个，姿态序列 ${singlePoses.join(' → ')}`,
    );

    // ── 场景 C：戳着戳着改成「抓住」→ 位移当场停住 ────────────────
    // 「按住就能把它抢回来」是文档里的承诺。判据是**按住够久**（≥250ms）而不是「手在
    // 上面」——点一下是逗它，按住才是抓它；这条断言正是把两者分开钉住。
    //
    // 为什么是「最后一下按住不放」而不是「连点之后再补几次轻按」：滑动只跑 0.3~0.9s
    // （逃离自己的速度），而生气脸亮着的那一拍里按下不打断姿态、连点又一直在补账本，
    // 所以「位移跑着的时候」这个窗口很窄。让第 7 下的按住跨进窗口里才验得稳：它在
    // 770ms 按下、1020ms 到阈值，而位移最早也要到 840+280=1120ms 才可能跑完。
    console.log('');
    console.log('场景 C：第 7 下按住不放（≥250ms）→ 位移应当当场停住');
    await reload();
    const pressed = await cdp.evaluate(
      SCENARIO({ clicks: 7, intervalMs: 110, tailMs: 2500, pressMs: TAP_PRESS_MS, holdLastMs: 900 }),
    );
    const pressedTrace = pressed.trace;
    const pressedFirst = pressedTrace[0];
    const pressedLast = pressedTrace[pressedTrace.length - 1];
    const heldDownAt = pressed.hold?.downAt ?? -1;
    const maturesAt = pressed.hold ? pressed.hold.downAt + pressed.hold.ms : -1;
    // 到阈值的那一刻 = 按住够久（250ms）的那一刻，而不是松手那一刻
    const grabAt = pressed.hold ? pressed.hold.downAt + 250 : -1;
    if (process.argv.includes('--timeline')) {
      console.log(
        `       按住落在 ${heldDownAt}ms，够久（+250ms）在 ${grabAt}ms，松手 ${maturesAt}ms`,
      );
      console.log(
        `       位移轨迹 ${pressedTrace.length} 点：${
          pressedLast ? `${pressedFirst?.x},${pressedFirst?.y}@${pressedFirst?.t}ms → ` +
            `${pressedLast.x},${pressedLast.y}@${pressedLast.t}ms` : '（没动）'
        }，计划落点 ${pressed.plan ? `${pressed.plan.toX},${pressed.plan.toY}（${pressed.plan.durationMs}ms）` : '—'}`,
      );
    }
    checkThat(
      '位移确实起步了（不然这条验的是「压根没跑」，不是「被按住」）',
      Boolean(pressedFirst) && pressedFirst.t < grabAt,
      `首个位移采样 ${pressedFirst?.t}ms，抓住的时刻 ${grabAt}ms`,
    );
    checkThat(
      '按住够久 → 位移当场停住（不再有新的采样点）',
      Boolean(pressedLast) && pressedLast.t <= grabAt + 150,
      `末个位移采样 ${pressedLast?.t}ms，抓住的时刻 ${grabAt}ms`,
    );
    checkThat(
      '停在半路（没有滑到计划落点）',
      Boolean(pressedLast) &&
        Boolean(pressed.plan) &&
        pressedLast.x < pressed.plan.toX,
      `末个采样 ${JSON.stringify(pressedLast)}，计划落点 ${pressed.plan?.toX}`,
    );

    // ── 场景 D：手停不下来（真机症状的复现）─────────────────────
    // 戳毛了的人不会立刻收手：生气脸只亮 ~1s，位移只跑 0.3~0.9s，所以**后几下的按压
    // 必然落在位移还在跑的时候**。这一刻中止条件如果还认「手在窗口上」，位移当场被掐死
    // ——生气脸照播（onset 在点击当场就切好了），窗口一动不动。这正是用户报的症状。
    //
    // 这个形状有个反直觉之处值得记着：连点本身会**把生气脸一直续上**（脸播完之后
    // 那一下 click 又把它从头切一遍），所以「生气脸播完」不是一个可以拿来做前置条件的
    // 时刻。真正的前置条件是「有按压落在位移的时间窗里」——按计划时长算，与是否被掐死无关。
    const STUBBORN_RUNS = 3;
    console.log('');
    console.log(`场景 D：连点 20 下停不下来 → 逃离仍须滑满全程 ×${STUBBORN_RUNS}`);
    const stubbornRuns = [];
    for (let run = 0; run < STUBBORN_RUNS; run += 1) {
      await reload();
      stubbornRuns.push(
        await cdp.evaluate(SCENARIO({ clicks: 20, intervalMs: 110, tailMs: 3500, pressMs: TAP_PRESS_MS })),
      );
    }
    /** 末个位移采样是否**正好**落在计划落点上（滑满全程 vs 半路掐死） */
    const landedOnTarget = (result) => {
      const last = result.trace[result.trace.length - 1];
      return Boolean(last && result.plan && last.x === result.plan.toX && last.y === result.plan.toY);
    };
    /**
     * 这一跑里有几下按压落在位移的时间窗里。
     *
     * 窗口用**计划**时长算（`首个采样 + plan.durationMs`），不是用实际轨迹——否则位移被
     * 掐短之后窗口跟着变短，这条前置条件会自己把自己证成真的。
     */
    const pressesInSlideWindow = (result) => {
      const first = result.trace[0];
      if (!first || !result.plan) return 0;
      const from = first.t;
      const to = first.t + result.plan.durationMs;
      return result.taps.filter((t) => t - TAP_PRESS_MS < to && t > from).length;
    };
    const stubbornAngry = stubbornRuns.flatMap((result) =>
      result.samples.filter((sample) => sample.pose === 'angry'),
    );
    const exposed = stubbornRuns.filter((result) => pressesInSlideWindow(result) > 0);
    const landed = stubbornRuns.filter(landedOnTarget);
    if (process.argv.includes('--timeline')) {
      for (const [index, result] of stubbornRuns.entries()) {
        const last = result.trace[result.trace.length - 1];
        console.log(
          `       第 ${index + 1} 跑：位移 ${result.trace.length} 点，` +
            `落点 ${last ? `${last.x},${last.y}@${last.t}ms` : '（没动）'} / ` +
            `计划 ${result.plan ? `${result.plan.toX},${result.plan.toY}（${result.plan.durationMs}ms）` : '—'}` +
            `，落在位移窗里的按压 ${pressesInSlideWindow(result)} 下`,
        );
      }
    }
    checkThat(
      '生气脸照常出现在连点过程中',
      stubbornAngry.length > 0,
      `生气采样 ${stubbornAngry.length} 帧`,
    );
    checkThat(
      '每一跑都有按压落在位移还在跑的时候（这条断言带不带电就看它）',
      exposed.length === STUBBORN_RUNS,
      `只有 ${exposed.length}/${STUBBORN_RUNS} 跑落在窗口里`,
    );
    checkThat(
      '手停不下来也滑满了全程（连点的按压不该把位移掐死）',
      landed.length === STUBBORN_RUNS,
      `${landed.length}/${STUBBORN_RUNS} 跑滑满；实际落点 ${JSON.stringify(
        stubbornRuns.map((result) => result.trace[result.trace.length - 1] ?? null),
      )}，计划落点 ${JSON.stringify(stubbornRuns.map((result) => result.plan))}`,
    );

    console.log('');
    if (failures === 0) {
      console.log('全部通过：连点当场生气、生气脸一路推进、随后只动窗口滑到远处；单点仍然只是被摸一下。');
    } else {
      console.log(`${failures} 项失败。`);
    }
  } finally {
    // 先请浏览器自己退：崩溃上报（Crashpad）会把 profile 里的
    // `CrashpadMetrics-active.pma` 映射着，进程还在时这个文件是删不掉的（EBUSY）。
    // 温和关闭能让它正常收尾，比事后强杀干净。
    const exited = new Promise((resolve) => {
      chrome.child.once('exit', resolve);
      setTimeout(resolve, 4_000);
    });
    await cdp.send('Browser.close').catch(() => {});
    await exited;
    cdp.close();
    // Windows 的 chrome.exe 是 launcher：杀它只杀掉壳，真正的浏览器是它的子孙。
    // 兜底再整棵树杀一次（launcher 已退时 taskkill 会失败，无害）。
    if (process.platform === 'win32') {
      spawnSync('taskkill', ['/PID', String(chrome.child.pid), '/T', '/F'], { stdio: 'ignore' });
    } else {
      chrome.child.kill('SIGKILL');
    }
    // 进程退出与句柄释放之间有间隙，删目录要重试几次，否则每跑一轮就在 %TEMP% 堆一个 profile
    let lastError;
    for (let attempt = 0; attempt < 12; attempt += 1) {
      try {
        rmSync(chrome.profile, { recursive: true, force: true });
        lastError = undefined;
        break;
      } catch (error) {
        lastError = error;
        await sleep(250);
      }
    }
    if (lastError) {
      console.error(`临时 profile 没删掉（${chrome.profile}）：${lastError.message}`);
    }
  }
  if (failures > 0) process.exit(1);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
