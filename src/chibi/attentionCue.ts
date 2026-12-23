/**
 * 用户注意力线索 → 巡游偏好。
 *
 * 后端 `get_pet_attention_cue` 把「前台驻留 + 输入节奏 + 应用语义」融合成一组系数；
 * 这里把它翻译成巡游计划真正能用的东西：各意图的倍率、倚靠时长倍率、小动作许可、
 * 节拍倍率。翻译是纯函数，方便在 Node 里确定性测试，也让 `planRoam` 保持可复现。
 *
 * 缺省策略刻意留空（返回 null）：拿不到线索时 `planRoam` 继续用原来那套固定概率，
 * 行为与引入该功能之前完全一致。
 */

/** 后端 `world::attention::PetCue` 的镜像。 */
export interface AttentionCue {
  posture: 'deep_focus' | 'working' | 'casual' | 'away';
  /** 是否在会议中。听会时输入很稀疏，但同样不该被打扰。 */
  meeting: boolean;
  /** 需要多安静（0..1）。 */
  quiet: number;
  /** 贴边/倚靠偏好（0..1）。 */
  edge_bias: number;
  /** 到达后做小动作的许可（0..1）。 */
  gesture_scale: number;
  /** 倚靠时长倍率。 */
  lean_scale: number;
  /** 巡游间隔倍率。 */
  cadence_scale: number;
  /** 线索置信度（0..1）。 */
  confidence: number;
  summary: string;
  updated_at: number;
}

/** 对各巡游意图的倍率（1 = 保持原有概率）。 */
export interface RoamBias {
  interest: number;
  patrol: number;
  edge: number;
  stroll: number;
  jump: number;
  lookout: number;
  /** 到达后做小动作的概率缩放（1 = 原有概率）。 */
  gestureScale: number;
  /** 倚靠时长倍率。 */
  leanScale: number;
  /** 巡游间隔倍率。 */
  cadenceScale: number;
}

/** 线索置信度低于此值时视为"还没看清"，不做任何偏好调整。 */
export const MIN_CUE_CONFIDENCE = 0.4;

/** 专注时把空闲秒数压在这个值以下，避免把"停下来想一想"当成"人走了"。 */
export const FOCUS_IDLE_CAP_SECONDS = 14.9;

const clamp = (value: number, min: number, max: number) =>
  Number.isFinite(value) ? Math.min(max, Math.max(min, value)) : min;

/**
 * 把注意力线索折算成巡游倍率。
 *
 * - 越安静 → 闲逛/围观越少，原地张望略增；
 * - 越倾向贴边 → 靠墙权重上升，长距离巡逻下降；
 * - 小动作许可直接缩放到达后的收尾动作概率。
 */
export function biasFromCue(cue: AttentionCue | null | undefined): RoamBias | null {
  if (!cue || !(cue.confidence >= MIN_CUE_CONFIDENCE)) return null;
  const quiet = clamp(cue.quiet, 0, 1);
  const edge = clamp(cue.edge_bias, 0, 1);
  return {
    interest: 1 - quiet * 0.8,
    patrol: 1 - edge * 0.7,
    edge: 1 + edge * 2.5,
    stroll: 1 - quiet * 0.85,
    jump: 1 - quiet * 0.85,
    lookout: 1 + quiet * 0.4,
    gestureScale: clamp(cue.gesture_scale, 0, 1),
    leanScale: clamp(cue.lean_scale, 0.5, 3),
    cadenceScale: clamp(cue.cadence_scale, 0.5, 4),
  };
}

/**
 * 交给 `RoamRhythm` 的空闲秒数。
 *
 * 巡游节奏里"空闲 ≥ 15 秒"意味着用户离开了，桌宠会切到活跃的快节拍。但深度工作时
 * 思考、读一段代码都会停手半分钟——那不是离开。专注姿态下把空闲时长压到阈值以下，
 * 让"回来陪你玩"的切换只发生在用户真的离开时。
 */
export function roamIdleSeconds(
  idleSeconds: number | null,
  cue: AttentionCue | null | undefined,
): number | null {
  if (idleSeconds === null || !Number.isFinite(idleSeconds)) return null;
  if (!cue || !(cue.confidence >= MIN_CUE_CONFIDENCE)) return idleSeconds;
  if (cue.posture !== 'deep_focus' && cue.posture !== 'working') return idleSeconds;
  return Math.min(idleSeconds, FOCUS_IDLE_CAP_SECONDS);
}

// ── 自主贴边 ────────────────────────────────────────────────────────────

/** 采样间隔：比巡游的一次行动还长，足够看清"他真的在忙"，又不会显得急躁。 */
export const AUTO_DOCK_POLL_MS = 30_000;
/** 连续几次"该安静"才真的贴上去（配合后端 90 秒迟滞，实际约 2.5 分钟专注）。 */
export const AUTO_DOCK_CONFIRM_READS = 2;
/** 连续几次"放松了"才退场，避免用户只是切一下标签页就被叫出来。 */
export const AUTO_DOCK_RELAX_READS = 2;
/** 贴边最长时长：再专注也要让用户偶尔看见它，避免"桌宠消失了"。 */
export const AUTO_DOCK_MAX_MS = 45 * 60_000;

export type AutoDockAction = 'none' | 'dock' | 'undock';

export interface AutoDockTrack {
  /** 连续观测到"需要安静"的次数。 */
  focusReads: number;
  /** 连续观测到"放松了"的次数。 */
  relaxReads: number;
  /**
   * 本次专注期是否已经贴过边又被收回。
   *
   * 用户把它拖出来、或贴满最长时长自动退场后置位，直到专注结束才清零——
   * 否则它会不停地重新贴回去，看起来像在跟用户较劲。
   */
  suppressed: boolean;
}

export interface AutoDockDockState {
  docked: boolean;
  /** 这次贴边是不是它自己发起的。用户自己贴的永远不自动收回。 */
  dockedByUs: boolean;
  /** 已经贴了多久。 */
  dockedForMs: number;
}

const quietCue = (cue: AttentionCue | null | undefined): AttentionCue | null =>
  cue && cue.confidence >= MIN_CUE_CONFIDENCE ? cue : null;

/**
 * 推进一拍自主贴边判定，返回更新后的计步器和这一拍该做什么。
 *
 * 纯函数：窗口位移留在组件里执行，判定规则可以在这里确定性测试。
 * 只对**深度专注或会议**贴边——普通工作仍然只是"走到边上靠着"，
 * 免得用户一整天都看不到桌宠。
 */
export function stepAutoDock(
  track: AutoDockTrack,
  cue: AttentionCue | null | undefined,
  dock: AutoDockDockState,
): { track: AutoDockTrack; action: AutoDockAction } {
  const usable = quietCue(cue);
  const focused = !!usable && (usable.posture === 'deep_focus' || usable.meeting === true);
  const relaxed = !!usable && (usable.posture === 'casual' || usable.posture === 'away');

  if (dock.docked) {
    if (!dock.dockedByUs) {
      return { track: { focusReads: 0, relaxReads: 0, suppressed: track.suppressed }, action: 'none' };
    }
    const relaxReads = relaxed ? track.relaxReads + 1 : 0;
    const tooLong = dock.dockedForMs >= AUTO_DOCK_MAX_MS;
    if (relaxReads >= AUTO_DOCK_RELAX_READS || tooLong) {
      // 超时退场时保留抑制位：本轮专注已经"陪够了"，别再贴回去。
      return {
        track: { focusReads: 0, relaxReads: 0, suppressed: !relaxed },
        action: 'undock',
      };
    }
    return { track: { focusReads: 0, relaxReads, suppressed: false }, action: 'none' };
  }

  // 未贴边：专注结束就解除抑制，下一轮专注可以重新贴。
  if (!focused) {
    return { track: { focusReads: 0, relaxReads: 0, suppressed: false }, action: 'none' };
  }
  if (track.suppressed) {
    return { track: { ...track, focusReads: 0, relaxReads: 0 }, action: 'none' };
  }
  const focusReads = track.focusReads + 1;
  if (focusReads < AUTO_DOCK_CONFIRM_READS) {
    return { track: { focusReads, relaxReads: 0, suppressed: false }, action: 'none' };
  }
  return { track: { focusReads: 0, relaxReads: 0, suppressed: false }, action: 'dock' };
}
