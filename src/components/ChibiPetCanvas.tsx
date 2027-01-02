import { ReplyWaiting } from '../chibi/replyWaiting';
import { createThoughtPlayback, thinkingStages } from '../chibi/stagedThinking';
import { characterAnimation, characterAssetSource, characterVisuals } from '../characterPackages';
import { CrossPresentation, type CrossPresentationEvent } from '../chibi/crossPresentation';
import { speechDisplayMotion } from '../chibi/speechPose';
import { CORNER_PHONE, CORNER_PHONE_ENTRY, cornerPhoneAt, isCornerPhone, type CornerPhone } from '../chibi/cornerPhone';
import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useRef,
  useState,
  type CSSProperties,
  type MutableRefObject,
  type WheelEvent as ReactWheelEvent,
} from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { currentMonitor, getCurrentWindow, getAllWindows } from '@tauri-apps/api/window';
import { getCharacterId } from '../characterContext';
import { useAppStore } from '../stores/useAppStore';
import { positioningCoordinator } from '../hooks/positioningCoordinator';
import { useDesktopPhysics } from '../hooks/useDesktopPhysics';
import {
  animation,
  CHIBI_CHARACTER_IDS,
  frameDurationMs,
  frameStyle,
  idleSheetSource,
  getMotion,
  IDLE_ACCENT,
  nativeMotion,
  pose,
  resolveMotion,
  reversePlayback,
  sheetUrl,
  totalDurationMs,
  type ChibiAnimationSpec,
  type ChibiDirection,
  type ChibiMotionSpec,
} from '../chibi/motionRegistry';
import { defaultSizeStyle } from '../chibi/defaultSize';
import { bottomDockContactPercent, bottomDockStyle } from '../chibi/dockSize';
import { AUTO_DOCK_POLL_MS, stepAutoDock, type AttentionCue, type AutoDockTrack } from '../chibi/attentionCue';
import {
  nextPoseBlinkDelayMs,
  POSE_BLINK_DOUBLE_CHANCE,
  POSE_BLINK_DOUBLE_GAP_MS,
  POSE_BLINK_DURATION_MS,
  POSE_BLINK_PATCH_FRAMES,
  POSE_BLINK_PATCH_HEIGHT,
  POSE_BLINK_PATCH_WIDTH,
  poseBlinkArtwork,
  poseBlinkSpec,
  type PoseBlinkSpec,
} from '../chibi/poseBlink';
import { planAmbientWalk, planPeerApproach, walkCycleTravelPx } from '../chibi/walkPlan';
import { quickTurnPlayback, playWalkingFrames } from '../chibi/movementPlayback';
import { leanHoldMs, MIN_ROAM_TRAVEL_PX, planRoam, type ScreenInterestPoint } from '../chibi/roamPlan';
import { RoamRhythm } from '../chibi/roamRhythm';
import { runSustainedPose } from '../chibi/sustainedPose';
import { leanContactX, leanWallPositions, wallLeanOffsets } from '../chibi/wallLean';
import { ambientLane, type PetRect } from '../chibi/ambientLane';
import { greetablePeer, peerApproachPosition, touchesBottom, touchingPeer, type PeerWorkArea } from '../chibi/peerApproach';
import { runSlide } from '../chibi/slideTrack';
import { dockClip, dockEntryPlayback, dockMotion, planScreenDock, type EdgeDockPlan, type DockSide } from '../chibi/edgeDock';
import { runFlee, FLEE_TAKEOVER_HOLD_MS, type FleeEnv } from '../chibi/fleeTrack';
import type { FleeGeometry } from '../chibi/fleePlan';
import { TapAngerLedger } from '../chibi/tapAnger';
import { isDissatisfied } from '../chibi/sulkMood';
import { SheetLoader } from '../chibi/sheetLoader';
import { FocusExpression } from '../chibi/focusExpression';
import type { FocusCue } from '../types';
import { IdleAccentRhythm } from '../chibi/idleAccentRhythm';
import { PetDirector, planGlance } from '../chibi/petDirector';
import { MicroLife, lifeSeed, lifeTempo, sampleRestMotion, type LifeSeed } from '../chibi/microLife';
import { MusicPulse } from '../chibi/musicPulse';
import { MediaGate, type MediaKind } from '../chibi/mediaGate';
import './ChibiPetCanvas.css';

interface MediaVerdictPayload {
  kind: MediaKind;
  is_music?: boolean;
  confidence?: number;
}

/**
 * 「等待回复」姿态的最长保持时间。
 *
 * 正常回复会在收到首字（chat:chunk）或终态事件（chat:done / chat:error / …）时退出思考。
 * 后端一旦卡死则不会有任何事件到达，超时后强制回落到静息姿态，避免桌宠永远循环思考动作。
 * 取值与 ChatController 的流式看门狗保持一致。
 */
const REPLY_THINKING_TIMEOUT_MS = 180_000;
const PHONE_ACTIVITY_MS = 8_000;
const PEER_CONTINUATION_GRACE_MS = 3_000;
const PEER_WALK_MAX_MS = 14_000;

interface PeerApproachEvent {
  stream_id: string;
  source_id: string;
  target_id: string;
  work_area: PeerWorkArea;
}

export interface PetInteractionMetrics {
  dragSessionId?: string;
  flung?: boolean;
  clickCount?: number;
  windowMs?: number;
  intervalMs?: number;
  pressDurationMs?: number;
  dragSpeedPxPerMs?: number;
  dragDistancePx?: number;
}

export type ChibiInteraction = 'single_click' | 'double_click' | 'rough_click';

declare global {
  interface Window {
    /**
     * 浏览器验收路由上的逃离位移轨迹（只有 `previewMode` 会写）。
     *
     * 预览页没有窗口可移：滑动的时间轴照跑，但采样点不下发给 Tauri 而是记在这里，
     * 验收脚本据此断言「真的从起点滑到了 `planFlee` 抽出的那个落点」——否则「逃离」
     * 这件事在浏览器里完全没有可观测面，只能靠姿态反推。
     */
    __chibiFleeTrace__?: Array<{ x: number; y: number; t: number }>;
    /**
     * 这一趟逃离的**计划落点**（只有 `previewMode` 会写）。
     *
     * 仅靠轨迹「有没有动」不够：位移被半路掐死时 `easeInOutCubic` 前段跑得快，采样点照样
     * 盖住大半距离，弱断言（「至少跑了 320px」）也会绿。记录计划落点，验收才能断言
     * 「最后一个采样点就是那个落点」——掐死与跑完是两回事。
     */
    __chibiFleePlan__?: { fromX: number; fromY: number; toX: number; toY: number; durationMs: number };
  }
}

/** 词表里声明过的动作名；pose 状态即动作名，不再单独维护一份枚举。 */
type ChibiPose = string;

const IDLE_SPEC = pose('idle');
const IDLE_SLOT = IDLE_SPEC.slot;
const TEND_SPEC = animation('tend');
const TEND_OUT_SPEC = animation('tend-out');
const SLEEP_WAKE_AFTER_MS = 5 * 60_000;

// Chromium shares an animated WebP's playback position with the preloaded
// image. A new React key alone can display the previous run's final frame.
// Re-select the same cached source once, after React's initial src update.
// Synchronous assignments in the same commit are coalesced by the browser.
function restartNativeAnimation(image: HTMLImageElement | null) {
  if (!image) return;
  requestAnimationFrame(() => {
    if (image.isConnected && image.complete && image.naturalWidth) image.src = image.src;
  });
}

/** 接话走位序列进行中仍可插入的动作：由用户操作或物理状态直接驱动。 */
const PEER_SEQUENCE_INTERRUPTS = new Set(['drag', 'land', 'dizzy', 'thinking', 'sleep', 'wake']);
/** 看手机序列进行中仍可插入的动作。 */
const PHONE_SEQUENCE_INTERRUPTS = new Set(['drag', 'land', 'dizzy', 'wake']);
/** 思考姿态只让这些动作立即接管，其余排到思考自然退场后。 */
const THINKING_INTERRUPTS = new Set(['drag', 'land', 'dizzy', 'sleep', 'wake']);
/** 生闷气的躲避窗口内仍可插入的动作。 */
const SULK_INTERRUPTS = new Set(['sulk', 'drag', 'land', 'dizzy']);
/** 正在做这些姿态时不再起新的转身序列。 */
const TURN_BLOCKING_POSES = new Set(['drag', 'land', 'dizzy', 'cast']);
/** 等待回复期间仍允许的即时反馈姿态。 */
const REPLY_WAIT_INTERRUPTS = new Set(['drag', 'land', 'dizzy']);

/**
 * 判断当前帧序列是否属于看手机动作（掏出手机 / 看手机）。
 *
 * 调用方决定何时结束动作，画布负责进场、循环和退场。
 */
function isPhoneAnimation(spec: ChibiMotionSpec | null): boolean {
  return spec?.kind === 'animation'
    && (spec.name === 'busy-in' || spec.name === 'busy-loop' || spec.name === 'busy-out');
}

/**
 * 一趟巡游至少要有这么多位移才值得迈步（px）。
 *
 * 距离采样本身在 `chibi/roamPlan`：非重力模式沿用对数取样，重力模式按
 * 巡逻/靠墙/闲逛三种意图给出目标。这里只保留「太短就不走」的下限。
 */
const WALK_DISTANCE_MIN_PX = MIN_ROAM_TRAVEL_PX;

/**
 * 屏幕兴趣点的刷新间隔（ms）。
 *
 * 本机全屏截图 + 亮度/边缘/彩度统计虽然便宜，也没必要每趟巡游都做一次：
 * 首次巡游抓一次，之后每 2–4 分钟更新；碰到别的捕获正在进行就 30s 后重试。
 */
const INTEREST_REFRESH_MIN_MS = 120_000;
const INTEREST_REFRESH_RANGE_MS = 120_000;
const INTEREST_BUSY_RETRY_MS = 30_000;

/** 桌宠与屏幕边缘保持的间隙（px）：贴着边站会显得被裁掉一半。 */
const EDGE_MARGIN_PX = 8;

/** 待机点缀被占用（说话/看手机/拖动/漫步/逃离）时的重试间隔（ms），远短于点缀本身间隔。 */
const IDLE_ACCENT_RETRY_MS = 1_000;
/** 双击/单击等交互让动作停留的默认时长。 */
const POSE_HOLD_MS = 900;
/** 开心余韵期间，鼠标凑近时主动亲近的最小间隔（ms）。 */
const WARM_GREET_COOLDOWN_MS = 8_000;
/** 工作台活动的旁观反应间隔（ms）：干活时偶尔抬头看两眼，避免每个事件都抢戏。 */
const WORK_WATCH_COOLDOWN_MS = 12_000;
/** 工作台回合完成 / 出错反应的最小间隔（ms）。 */
const WORK_DONE_COOLDOWN_MS = 15_000;
const WORK_ERROR_COOLDOWN_MS = 20_000;

    /**
     * 单击（摸头）的反应池：`[动作名, 权重]`，空串代表「这一下不播表情」。
     *
     * 权重不等是刻意的：`happy` 仍是被摸头最自然的那一个，但不再是必然；`smug` 稍多给一点，
     * 因为随机池最需要「和上一次不一样」。空串要占够比例，否则池子退化成「每次都有表情」。
     */
const TAP_REACTIONS: ReadonlyArray<readonly [string, number]> = [
  ['smug', 4],
  ['think', 3],
  ['happy', 3],
  ['', 3],
];

/**
 * 逃离的落点区间（px）。
 *
 * 下限决定「多远才算跑开」：低于它只是原地蹭一下，用户读成「没反应」。
 * 上限决定「一趟跑多远」：逃离是一口气的冲刺，横跨整个桌面会显得像被瞬移。
 *
 * 「多久到位」不在这里——那是 `chibi/fleeTrack` 的 `FLEE_SPEED_PX_PER_MS`：这两条
 * 讲的是**跑多远**（场地问题），速度讲的是**跑多快**（手感问题），混在一起改起来会打架。
 */
const FLEE_MIN_DISTANCE_PX = 320;
const FLEE_MAX_DISTANCE_PX = 900;

/** 让动作先起一拍，再快速挪开窗口。 */
const FLEE_ANGER_BEAT_MS = 90;
const SULK_DODGE_COOLDOWN_MS = 2_500;

/**
 * 浏览器 QA 路由（`?view=rig_preview`）里的合成舞台几何。
 *
 * 预览页没有窗口也没有显示器，几何读不出来；给一组固定值，落点抽签与滑动时间轴就能在
 * 浏览器里照常跑完，验收脚本据此断言落点区间与时长。真机不会走到这里。
 */
const PREVIEW_FLEE_GEOMETRY: FleeGeometry = {
  fromX: 120,
  fromY: 60,
  windowWidth: 213,
  monitorX: 0,
  monitorWidth: 1_280,
  marginPx: EDGE_MARGIN_PX,
};

/**
 * 从反应池里按权重抽一个动作名，空串表示这次不播表情。
 *
 * 不播是**主动的**结果而非兜底：这一下只是被戳了，角色该干嘛干嘛去，
 * 所以调用方拿到空串时什么都不做，让待机与自然眨眼照常继续。
 * `warm` 为真（开心余韵）时更偏向 `happy`，不太会无动于衷。
 */
function pickTapReaction(characterId: string, warm = false): string {
  const pool: Array<readonly [string, number]> = warm
    ? [['smug', 4], ['happy', 6], ['think', 2], ['', 1]]
    : [...TAP_REACTIONS];
  if (getMotion('tap', characterId)) pool.push(['tap', warm ? 4 : 5]);
  if (getMotion('spin', characterId)) pool.push(['spin', 2]);
  const total = pool.reduce((sum, [, weight]) => sum + weight, 0);
  let roll = Math.random() * total;
  for (const [motion, weight] of pool) {
    roll -= weight;
    if (roll < 0) return motion;
  }
  return '';
}

const wait = (durationMs: number) => new Promise<void>((resolve) => {
  window.setTimeout(resolve, durationMs);
});

export interface ChibiPetCanvasHandle {
  /**
   * 播一个表情/动作多久。
   *
   * 图集格位（如 `dizzy`）**必须**给时长：格位自己不会计时，`durationMs` 为 0 或省略
   * 时它会一直挂着。帧序列自带节奏，时长被忽略。
   */
  setExpression: (name: string, durationMs?: number) => void;
  playMotion: (group: string, index?: number) => void;
  focus: (x: number, y: number) => void;
  setScale: (scale: number) => void;
  getScale: () => number;
  refitModel: () => void;
  resetExpression: () => void;
  /**
   * 播放 `busy` 动作：掏出手机并循环播放「看手机」，直到调用 {@link stopBusy}。
   * 进场或循环期间重复调用会延续当前帧序列。
   */
  startBusy: () => void;
  /**
   * 结束看手机动作：倒放「掏出手机」，再回到当前基准姿态。
   *
   * 若进场还没演完就退出，从当前那一格往回倒，而不是跳到最后再整段收一遍。
   */
  stopBusy: () => void;
  previewWalk: (direction: 'left' | 'right') => void;
  previewTurn: (direction: 'left' | 'right') => void;
  previewBlink: () => void;
  /**
   * 智能避让开场：快速转身面向 direction，转身结束 resolve（false 表示被打断）。
   *
   * 结束后**停在转身末帧**（侧身面向移动方向），不回落基准姿态——回落会让「转身完成」
   * 与「起步走动」之间闪一帧正面待机。由调用方接着播走动（`playWalk`）或回正
   * （`playTurnBack`）。
   */
  playTurn: (direction: 'left' | 'right') => Promise<boolean>;
  /**
   * 智能避让收尾：从侧身反向转回正面，随后回落到 idle。false 表示被打断。
   *
   * 与 `playTurn` 配对，构成位移前后的转身过渡；走动未播（纵向位移）时不必调用。
   */
  playTurnBack: () => Promise<boolean>;
  /** Play a fixed number of walking frames. */
  playWalk: (direction: 'left' | 'right', frames: number, frameDelayMs: number) => Promise<boolean>;
  /** Turn, walk for the lifetime of the window move, then turn back on arrival. */
  walkWhileMoving: (
    direction: ChibiDirection,
    frameDelayMs: number,
    move: (interrupted: () => boolean) => Promise<boolean>,
    shouldAbort: () => boolean,
  ) => Promise<void>;
  /** Load and start vertical hovering; returned cleanup only stops this movement. */
  startVerticalMove: () => Promise<(() => void) | null>;
  /** 长按进度环出现时开始"施法召唤窗口"动画：durationMs 内正向播完（与进度环填充同步）；不被 pressed 状态打断。 */
  startCast: (durationMs: number) => void;
  /** 长按取消：从当前帧倒放回初始帧，随后回 idle。 */
  cancelCast: () => void;
  /** 长按完成：施法立即结束归位 idle（正常应已自然播完，此处兜底）。 */
  stopCast: () => void;
}

export interface ChibiPetCanvasProps {
  modelUrl?: string;
  onReady?: () => void;
  onExpressionEnd?: () => void;
  onModelClick?: () => void;
  mouseFollowMode?: 'always' | 'window' | 'off';
  onScaleChange?: (scale: number) => void;
  onResetScale?: () => void;
  /**
   * 一次点击手势的结果：单击、双击，或「戳烦了」（{@link TAP_ANNOY_THRESHOLD}）。
   * 前两者由点击节奏区分，`rough_click` 由画布内的戳烦了账本判定，三者互斥。
   */
  onInteraction?: (interaction: ChibiInteraction, metrics?: PetInteractionMetrics) => void;
  onOpenQuickChat?: () => void;
  /** Kept compatible with ModelCanvas while stage walking is coordinated above the renderer. */
  ambientMotionEnabled?: boolean;
  desktopPhysicsEnabled?: boolean;
  gameMode?: boolean;
  autoDockWhenFocused?: boolean;
  /** Browser-only visual QA route; avoids subscribing to unavailable Tauri events. */
  previewMode?: boolean;
}

function normalizeCharacterId(): string {
  const id = (getCharacterId() ?? '').toLowerCase();
  if (id && CHIBI_CHARACTER_IDS.includes(id)) return id;
  return id || CHIBI_CHARACTER_IDS[0] || '';
}

/** Natural and requested blinks share a clock without advancing the sprite. */
function PoseBlinkOverlay({ spec, artwork, automatic, canBlink, requestRef, frame }: {
  frame: number;
  spec: PoseBlinkSpec;
  artwork: string;
  automatic: boolean;
  canBlink: () => boolean;
  requestRef: MutableRefObject<(() => void) | null>;
}) {
  const overlayRef = useRef<SVGSVGElement>(null);
  const [readyArtwork, setReadyArtwork] = useState<string | null>(null);

  useEffect(() => {
    const overlay = overlayRef.current;
    if (!overlay || readyArtwork !== artwork) return;
    const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
    const visible = () => !document.hidden && !reducedMotion.matches;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let blinking = false;
    let allowFollowUp = false;

    const stop = () => {
      clearTimeout(timer);
      timer = undefined;
      blinking = false;
      overlay.classList.remove('is-blinking');
    };
    const schedule = (delayMs?: number, allowDouble = true) => {
      if (!automatic || !visible()) return;
      timer = setTimeout(() => {
        if (!blink(allowDouble)) schedule();
      }, delayMs ?? nextPoseBlinkDelayMs());
    };
    const blink = (allowDouble: boolean) => {
      if (blinking || !visible() || !canBlink()) return false;
      clearTimeout(timer);
      timer = undefined;
      blinking = true;
      allowFollowUp = allowDouble;
      overlay.classList.add('is-blinking');
      return true;
    };
    const finishBlink = (event: AnimationEvent) => {
      if (!blinking || event.animationName !== 'chibi-pose-blink-frames') return;
      stop();
      if (allowFollowUp && Math.random() < POSE_BLINK_DOUBLE_CHANCE) {
        schedule(POSE_BLINK_DOUBLE_GAP_MS, false);
      } else {
        schedule();
      }
    };
    const reset = () => {
      stop();
      schedule();
    };

    requestRef.current = () => { blink(false); };
    overlay.addEventListener('animationend', finishBlink);
    document.addEventListener('visibilitychange', reset);
    reducedMotion.addEventListener('change', reset);
    schedule();
    return () => {
      requestRef.current = null;
      overlay.removeEventListener('animationend', finishBlink);
      document.removeEventListener('visibilitychange', reset);
      reducedMotion.removeEventListener('change', reset);
      stop();
    };
  }, [spec, artwork, readyArtwork, automatic, canBlink, requestRef]);

  return (
    <svg
      ref={overlayRef}
      className="chibi-pose-blink"
      viewBox="0 0 512 512"
      aria-hidden="true"
      data-artwork-ready={readyArtwork === artwork}
      style={{
        '--blink-duration': `${POSE_BLINK_DURATION_MS}ms`,
        '--blink-patch-width': `${POSE_BLINK_PATCH_WIDTH}px`,
      } as CSSProperties}
    >
      <svg x={spec.x} y={spec.y + (spec.offsetY?.[frame] ?? 0)} width={POSE_BLINK_PATCH_WIDTH} height={POSE_BLINK_PATCH_HEIGHT}
        viewBox={`0 0 ${POSE_BLINK_PATCH_WIDTH} ${POSE_BLINK_PATCH_HEIGHT}`} overflow="hidden">
        <image
          key={artwork}
          className="chibi-pose-blink-strip"
          href={artwork}
          y={-spec.row * POSE_BLINK_PATCH_HEIGHT}
          width={POSE_BLINK_PATCH_WIDTH * POSE_BLINK_PATCH_FRAMES}
          height={POSE_BLINK_PATCH_HEIGHT * spec.rows}
          onLoad={() => setReadyArtwork(artwork)}
        />
      </svg>
    </svg>
  );
}

/** Renders the desk pet's atlas poses and timed motions on the shared stage. */
export const ChibiPetCanvas = forwardRef<ChibiPetCanvasHandle, ChibiPetCanvasProps>(
  function ChibiPetCanvas(
    {
      onReady,
      onExpressionEnd,
      onModelClick,
      mouseFollowMode = 'window',
      onScaleChange,
      onResetScale,
      onInteraction,
      onOpenQuickChat,
      ambientMotionEnabled = true,
      desktopPhysicsEnabled = false,
      gameMode = false,
      autoDockWhenFocused = false,
      previewMode = false,
    },
    ref,
  ) {
    const characterId = normalizeCharacterId();
    const focusExpressionRef = useRef<FocusExpression | null>(null);
    const WALK_SPEC = animation('walk', characterId);
    const CAST_SPEC = animation('cast', characterId);
    const BUSY_IN_SPEC = animation('busy-in', characterId);
    const BUSY_LOOP_SPEC = animation('busy-loop', characterId);
    const BUSY_IN_FRAMES = Array.from({ length: BUSY_IN_SPEC.frames }, (_, i) => i);
    const BUSY_OUT = reversePlayback(BUSY_IN_SPEC);
    const SLEEP_SPEC = animation('sleep', characterId);
    const WAKE_SPEC = animation('wake', characterId);
    // 起步和回身共用角色图集，确保两段动作在同一侧身帧交接。
    const TURN_SPEC = animation('turn', characterId);
    const { frames: TURN_IN_FRAMES, durations: TURN_IN_DURATIONS } = quickTurnPlayback(TURN_SPEC.frames);
    const TURN_BACK = reversePlayback(TURN_SPEC);
    const stageRef = useRef<HTMLDivElement | null>(null);
    const setStageGaze = useCallback((x: number, y: number) => {
      const stage = stageRef.current;
      stage?.style?.setProperty('--gaze-x', `${x}px`);
      stage?.style?.setProperty('--gaze-y', `${y}px`);
    }, []);
    const directorRef = useRef<PetDirector | null>(null);
    if (!directorRef.current) {
      directorRef.current = new PetDirector(characterId, Date.now(), characterVisuals(characterId).companion);
    }
    const lifeSeedRef = useRef<LifeSeed | null>(null);
    if (!lifeSeedRef.current) lifeSeedRef.current = lifeSeed();
    const lastWarmGreetAtRef = useRef(0);
    const lastWorkWatchAtRef = useRef(0);
    const lastWorkDoneAtRef = useRef(0);
    const lastWorkErrorAtRef = useRef(0);
    const lastPcmAtRef = useRef(0);
    const lastMusicBeatAtRef = useRef(0);
    const mediaGateRef = useRef<MediaGate | null>(null);
    const leanOffsetRef = useRef<{ token: number; offsets: number[] } | null>(null);
    const [leanHoldToken, setLeanHoldToken] = useState<number | null>(null);
    const blinkRequestRef = useRef<(() => void) | null>(null);
    const physicsLayerRef = useRef<HTMLDivElement | null>(null);
    const physics = useDesktopPhysics(desktopPhysicsEnabled && !previewMode, physicsLayerRef);
    const [poseName, setPoseName] = useState<ChibiPose>('idle');
    const poseNameRef = useRef<ChibiPose>('idle');
    const waitingForReplyRef = useRef(false);
    const thinkingExitRef = useRef<{ motion: string; durationMs?: number } | null>(null);
    const [failedStages, setFailedStages] = useState('');
    const stages = thinkingStages(characterId);
    const stagesPath = stages ? sheetUrl(stages, characterId, 'left') : '';
    const staged = !!stagesPath && stagesPath !== failedStages;
    const crossPresentationRef = useRef(new CrossPresentation(characterId));
    const peerFacingRef = useRef<{ peer: string; direction: ChibiDirection; token: number; shown: number; sideOn: boolean } | null>(null);
    const [, setCrossVersion] = useState(0);
    const [audioPlaying, setAudioPlaying] = useState(false);
    const [fling, setFling] = useState({ generation: 0, active: false });
    const wasAirborneRef = useRef(false);
    const landedInFlightRef = useRef(false);
    const flingActiveRef = useRef(false);
    flingActiveRef.current = fling.active;
    const presenceMode = useAppStore(state => state.presenceState);
    const presenceModeRef = useRef(presenceMode);
    presenceModeRef.current = presenceMode;
    // 贴边由后端几何裁决，与 presence 的对话语义正交。
    // 同一次入场从 Docking 到 Docked 只更新全局状态，不重启动画或取消剩余帧。
    const dockState = useAppStore(state => state.dockState === 'Off' ? 'Off' : 'Active');
    const restingOnDesktop = dockState === 'Off' && presenceMode === 'rest';
    const offline = presenceMode === 'offline';
    /** 用函数读 store 而非局部 ref：TS 会把同一函数体里已检查过的值窄化成常量。 */
    const dockOff = () => useAppStore.getState().dockState === 'Off';
    const edgeSettledRef = useRef(false);
    const [edgeSettled, setEdgeSettled] = useState(false);
    const markEdgeSettled = useCallback((settled: boolean) => {
      edgeSettledRef.current = settled;
      setEdgeSettled(settled);
    }, []);
    const dockPlanRef = useRef<EdgeDockPlan | null>(null);
    const requestedDockRef = useRef<DockSide | undefined>();
    /** 主动入场（Docking）指定的边；不设 requestedDockRef 以复用 enterEdge 的走路路径。 */
    const dockSideRef = useRef<DockSide | undefined>();
    /**
     * 后端 dock 层的当前 epoch。所有位置 / region 写入都必须带上它，
     * 这样 undock 之后仍在飞行的动画采样会被 Rust 侧静默丢弃。
     */
    const dockEpochRef = useRef(0);
    const [dockRevision, setDockRevision] = useState(0);
    const [edgeClip, setEdgeClip] = useState<string | undefined>();
    const visibleSpeech = useAppStore(state => !!state.currentBubble?.trim()
      || state.settledBubbles.some(bubble => !!bubble.text.trim()));
    const speakingRef = useRef(false);
    speakingRef.current = !previewMode && (audioPlaying || visibleSpeech);
    const [walkDirection, setWalkDirection] = useState<ChibiDirection>('left');
    const walkDirectionRef = useRef<ChibiDirection>('left');
    walkDirectionRef.current = walkDirection;
    const [sheetLoader] = useState(() => new SheetLoader());
    useEffect(() => { sheetLoader.setCapacity(gameMode ? 1 : 2); }, [gameMode, sheetLoader]);
    const [sheetVersion, setSheetVersion] = useState(0);
    useEffect(() => {
      if (poseName !== 'idle') return;
      if (gameMode) {
        sheetLoader.clear(true);
        return;
      }
      // After resting in `idle` for 8s, drop non-pinned decoded animation sheets
      // (28-40 MB RGBA each) instead of retaining them indefinitely across pet windows.
      const timer = window.setTimeout(() => sheetLoader.clear(true), 8_000);
      return () => window.clearTimeout(timer);
    }, [gameMode, poseName, sheetLoader]);
    const idleSheet = idleSheetSource(characterId);
    useEffect(() => {
      if (!idleSheet) return;
      let cancelled = false;
      void sheetLoader.pin(idleSheet).then(() => {
        if (!cancelled) setSheetVersion(version => version + 1);
      });
      return () => { cancelled = true; };
    }, [idleSheet, sheetLoader]);
    const [frame, setFrame] = useState(0);
    /** 智能避让指定的走动帧间隔（ms）；为 null 时按图集固有节奏播放。 */
    const walkFrameDelayMsRef = useRef<number | null>(null);
    /** 智能避让播放的走动帧数；为 null 时按固有节奏持续循环。 */
    const walkTargetFramesRef = useRef<number | null>(null);
    const [pressed, setPressed] = useState(false);
    const pressedRef = useRef(false);
    const tapFeedbackRef = useRef<HTMLDivElement>(null);
    const tapFeedbackAnimationRef = useRef<Animation | null>(null);
    useEffect(() => () => { tapFeedbackAnimationRef.current?.cancel(); }, []);

    // Animate a separate layer so tap feedback composes with expression/idle transforms.
    const playTapFeedback = () => {
      tapFeedbackAnimationRef.current?.cancel();
      if (window.matchMedia('(prefers-reduced-motion: reduce)').matches) return;
      const layer = tapFeedbackRef.current;
      if (!layer) return;
      tapFeedbackAnimationRef.current = layer.animate([
        { transform: 'translateY(0) scale(1, 1)', offset: 0 },
        { transform: 'translateY(1%) scale(1.08, .88)', offset: .16 },
        { transform: 'translateY(-1.5%) scale(.96, 1.07)', offset: .40 },
        { transform: 'translateY(.4%) scale(1.03, .97)', offset: .64 },
        { transform: 'translateY(-.2%) scale(.99, 1.02)', offset: .82 },
        { transform: 'translateY(0) scale(1, 1)', offset: 1 },
      ], { duration: 420, easing: 'cubic-bezier(.22,.7,.35,1)' });
    };
    /**
     * 左键此刻是否按着（不分姿态）。
     *
     * 与 `pressedRef` 是两件事：`pressedRef` 表达「按在一张**可持续的姿态**上，所以打断它」，
     * 播帧序列时按下并不会置真（否则每一按都会把正在播的动画掐掉）。而「有没有人按着」
     * 是逃离要问的问题，与当前播的是格位还是帧序列无关，所以单独记一份。
     */
    const pressAliveRef = useRef(false);
    /** 这一次按下的时刻。逃离要知道的是「按了多久」，不只是「按没按」。 */
    const pressStartedAtRef = useRef(0);
    const sequenceTokenRef = useRef(0);
    const poseTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
    const clickTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
    /** 戳烦了账本（判定规则见 chibi/tapAnger）。 */
    const tapLedgerRef = useRef(new TapAngerLedger());
    const nextSulkDodgeAtRef = useRef(0);
    const hoverDodgeDirectionRef = useRef<ChibiDirection | null>(null);
    const moodDissatisfied = useAppStore(state => isDissatisfied(state.currentMood));
    const moodEnergy = useAppStore(state =>
      typeof state.currentMood?.energy === 'number' ? state.currentMood.energy : null);
    const recentTapTimesRef = useRef<number[]>([]);
    const lastPressDurationRef = useRef<number | undefined>(undefined);
    /** 一趟逃离是否还在跑：期间点击一律不改动作，免得把正在跑的位移打断在半路。 */
    const fleeingRef = useRef(false);
    const scaleRef = useRef(1);
    const scaleHoldRef = useRef<ReturnType<typeof setTimeout> | null>(null);
    const scalePressRef = useRef(false);
    const scalePressPositionRef = useRef({ x: 0, y: 0 });
    const cancelScaleHold = useCallback(() => {
      if (scaleHoldRef.current !== null) clearTimeout(scaleHoldRef.current);
      scaleHoldRef.current = null;
    }, []);
    useEffect(() => {
      const release = () => {
        cancelScaleHold();
        if (scalePressRef.current) suppressClickUntilRef.current = Date.now() + 300;
        scalePressRef.current = false;
      };
      const cancelPress = () => {
        if (pressAliveRef.current) suppressClickUntilRef.current = Date.now() + 300;
        pressAliveRef.current = false;
        lastPressDurationRef.current = undefined;
        pressedRef.current = false;
        setPressed(false);
        stageRef.current?.style.setProperty('--gaze-x', '0px');
        stageRef.current?.style.setProperty('--gaze-y', '0px');
        release();
      };
      const keyUp = (event: KeyboardEvent) => {
        if (event.key === 'Control' && !event.ctrlKey) cancelPress();
        if (event.key === 'Shift' && !previewMode) cancelScaleHold();
      };
      let disposed = false;
      let unlisten: UnlistenFn | undefined;
      if (!previewMode) {
        void getCurrentWindow().listen('pet:ctrl-released', cancelPress).then(off => {
          if (disposed) off();
          else unlisten = off;
        }).catch(() => {});
      }
      window.addEventListener('mouseup', release);
      window.addEventListener('blur', cancelPress);
      window.addEventListener('keyup', keyUp);
      return () => {
        disposed = true;
        unlisten?.();
        cancelScaleHold();
        window.removeEventListener('mouseup', release);
        window.removeEventListener('blur', cancelPress);
        window.removeEventListener('keyup', keyUp);
      };
    }, [cancelScaleHold, previewMode]);
    const suppressClickUntilRef = useRef(0);
    const phoneAnimationPhaseRef = useRef<'idle' | 'in' | 'loop' | 'out'>('idle');
    // Keep channel activity independent of the current animation and its pose timer.
    const phoneTimerRef = useRef<number | null>(null);
    /** 进场动画播到第几帧。半路退出时据此决定倒放起点。 */
    const phoneEntryFrameRef = useRef(0);
    const sleepPhaseRef = useRef<'idle' | 'in' | 'loop' | 'out'>('idle');
    const wakeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
    const afterWakeRef = useRef<(() => void) | undefined>();
    const onReadyRef = useRef(onReady);

    useEffect(() => {
      onReadyRef.current = onReady;
    }, [onReady]);

    const clearPoseTimer = useCallback(() => {
      if (poseTimerRef.current) {
        clearTimeout(poseTimerRef.current);
        poseTimerRef.current = null;
      }
    }, []);

    const [nativeRole, setNativeRole] = useState<'forward' | 'reverse' | 'off'>('forward');
    const [nativeRun, setNativeRun] = useState(0);
    const [readyNative, setReadyNative] = useState<string | null>(null);
    const autoDockTrackRef = useRef<AutoDockTrack>({ focusReads: 0, relaxReads: 0, suppressed: false });
    const autoDockedRef = useRef<{ since: number } | null>(null);

    const setActivePose = useCallback((next: ChibiPose) => {
      // Commit the new sheet and its initial index together. Waiting for the
      // loop effect to reset it briefly paints the previous action's frame.
      if (poseNameRef.current !== next) setFrame(0);
      poseNameRef.current = next;
      setPoseName(next);
      setNativeRole('forward');
      setNativeRun(run => run + 1);
    }, []);

    /**
     * 是否停在基准姿态上（`idle`）。
     *
     * 基准姿态只有 `idle`：所有表情都是限时的，播完必然回到这里，因此不存在
     * 长期挂着的「心情底色」格位——那种格位会一直骗人，还会让自主漫步永久冻结。
     */
    const isAtRest = useCallback(() => poseNameRef.current === 'idle' && !speakingRef.current &&
      !crossPresentationRef.current.motion && !positioningCoordinator.peerConversationInProgress, []);
    const canBlink = useCallback(() => !pressAliveRef.current && !positioningCoordinator.dragInFlight
      && !positioningCoordinator.fullscreenHidden && !positioningCoordinator.fullscreenInFlight, []);

    /**
     * 回到基准姿态：等待首字时回「思考中」，看手机期间回循环，否则回 `idle`。
     *
     * 看手机期间插播的一次性动作（说话、表情、触摸反应）播完后回到看手机循环。
     */
    const returnToTone = useCallback((token?: number) => {
      if (token !== undefined && sequenceTokenRef.current !== token) return;
      poseTimerRef.current = null;
      walkFrameDelayMsRef.current = null;
      walkTargetFramesRef.current = null;
      if (presenceModeRef.current === 'rest') {
        setActivePose(SLEEP_SPEC.name); setFrame(SLEEP_SPEC.frames - 1); return;
      }
      if (!dockOff() && edgeSettledRef.current) {
        const spec = animation(dockMotion(dockPlanRef.current?.side ?? 'right'), characterId);
        setActivePose(spec.name); setFrame(spec.frames - 1); return;
      }
      if (waitingForReplyRef.current) {
        const alreadyThinking = poseNameRef.current === 'thinking';
        setActivePose('thinking');
        if (!alreadyThinking) setFrame(0);
        onExpressionEnd?.();
        return;
      }
      if (phoneAnimationPhaseRef.current === 'in' || phoneAnimationPhaseRef.current === 'loop') {
        // 进场被打断（按住、或被插播动作顶掉）也落进循环：停在进场半路的一格上
        // 没有任何含义，看起来就是卡住了。
        phoneAnimationPhaseRef.current = 'loop';
        const alreadyLooping = poseNameRef.current === BUSY_LOOP_SPEC.name;
        setActivePose(BUSY_LOOP_SPEC.name);
        // 已经在循环里就别再置 0：循环推进器按自己的节拍走，重复置帧会和它打架。
        if (!alreadyLooping) setFrame(0);
        onExpressionEnd?.();
        return;
      }
      setActivePose('idle');
      setFrame(IDLE_SLOT);
      onExpressionEnd?.();
    }, [characterId, onExpressionEnd, setActivePose]);

    /**
     * 逐帧播放一段序列；返回 false 表示被新的动作或用户按压打断。
     *
     * `onFrame` 让调用方跟住播放进度（掏出手机时用它记下「演到第几格」，半路退出就能
     * 从那一格往回倒）。它只在真正换帧时回调，不在被打断时补一次。
     */
    const playFrames = useCallback(async (
      spec: ChibiAnimationSpec,
      frames: number[],
      durations: number[],
      token: number,
      poseLabel: string,
      direction?: ChibiDirection,
      onFrame?: (index: number) => void,
      shouldAbort?: () => boolean,
      native: 'forward' | 'reverse' | 'off' = 'forward',
    ): Promise<boolean> => {
      const facing = direction ?? walkDirectionRef.current;
      const stopped = () => sequenceTokenRef.current !== token || pressedRef.current || shouldAbort?.();
      // Decode the walk sheet during the turn. Movement can start once both
      // the side-on pose and the walk sheet are ready.
      const motion = animation(spec.name, characterId);
      const nextSpec = spec.name === TURN_SPEC.name && native !== 'reverse' ? animation(WALK_SPEC.name, characterId)
        : spec.name === BUSY_IN_SPEC.name ? animation(BUSY_LOOP_SPEC.name, characterId) : null;
      const nativeClip = native !== 'off' ? nativeMotion(motion, characterId, facing, native === 'reverse' ? 'reverse' : null) : null;
      const nextNative = nextSpec?.name === BUSY_LOOP_SPEC.name ? nativeMotion(nextSpec, characterId, facing) : null;
      const primarySource = nativeClip?.path ?? sheetUrl(motion, characterId, facing);
      const nextSource = nextSpec ? (nextNative?.path ?? sheetUrl(nextSpec, characterId, facing)) : null;
      const primaryReady = primarySource ? sheetLoader.load(primarySource) : Promise.resolve(true);
      const nextReady = nextSource ? sheetLoader.load(nextSource) : Promise.resolve(true);
      if (!await primaryReady || (spec.name !== TURN_SPEC.name && !await nextReady) || stopped()) return false;
      setActivePose(poseLabel);
      setNativeRole(native);
      if (direction) setWalkDirection(direction);
      // 原生片段的节奏由浏览器按片段自己的帧时长推进，这里只负责等它播完。传进来的
      // frames/durations 是图集路径的时序（转身被压成 20ms 一格），比片段短就会在末帧
      // 之前被下一段动作抢走画面；比片段长则是有意停留（单帧静图的持续时长），照旧。
      const spanMs = durations.reduce((total, duration) => total + duration, 0);
      const clock = nativeClip && spanMs < nativeClip.durationMs
        ? {
          frames: Array.from({ length: nativeClip.frames }, (_, index) => index),
          durations: Array.from({ length: nativeClip.frames }, () => nativeClip.durationMs / nativeClip.frames),
        }
        : { frames, durations };
      let deadline = performance.now();
      for (let index = 0; index < clock.frames.length; index += 1) {
        if (stopped()) return false;
        onFrame?.(index);
        setFrame(clock.frames[index]);
        deadline += clock.durations[index] ?? clock.durations[clock.durations.length - 1]
          ?? frameDurationMs(spec, index);
        await wait(Math.max(0, deadline - performance.now()));
      }
      return await nextReady && !stopped();
    }, [characterId, setActivePose, sheetLoader]);

    // 新事件在起身完成后接管；连续消息只保留最新动作，不重播起身。
    const wakeUp = useCallback((after?: () => void): boolean => {
      if (presenceModeRef.current === 'rest') return false;
      if (sleepPhaseRef.current === 'idle') return false;
      if (after) afterWakeRef.current = after;
      if (sleepPhaseRef.current === 'out') return true;
      sleepPhaseRef.current = 'out';
      if (wakeTimerRef.current) clearTimeout(wakeTimerRef.current);
      wakeTimerRef.current = null;
      clearPoseTimer();
      const token = ++sequenceTokenRef.current;
      void (async () => {
        await playFrames(WAKE_SPEC, Array.from({ length: WAKE_SPEC.frames }, (_, i) => i),
          WAKE_SPEC.durations, token, WAKE_SPEC.name);
        if (sequenceTokenRef.current !== token) return;
        sleepPhaseRef.current = 'idle';
        const next = afterWakeRef.current;
        afterWakeRef.current = undefined;
        returnToTone(token);
        next?.();
      })();
      return true;
    }, [characterId, clearPoseTimer, playFrames, returnToTone]);

    const startIdleRoutine = useCallback((routine: 'sleep' | 'tend' = characterVisuals(characterId).idleRoutine ?? 'sleep', persistent = false) => {
      if (sleepPhaseRef.current !== 'idle' || phoneAnimationPhaseRef.current !== 'idle'
        || pressedRef.current || positioningCoordinator.fleeInFlight) return;
      clearPoseTimer();
      const token = ++sequenceTokenRef.current;
      const spec = routine === 'sleep' ? SLEEP_SPEC : TEND_SPEC;
      if (routine === 'sleep') sleepPhaseRef.current = 'in';
      void (async () => {
        const completed = await playFrames(spec, Array.from({ length: spec.frames }, (_, i) => i),
          spec.durations, token, spec.name);
        if (!completed) return;
        if (routine === 'tend') {
          const ended = await playFrames(TEND_OUT_SPEC,
            Array.from({ length: TEND_OUT_SPEC.frames }, (_, i) => i),
            TEND_OUT_SPEC.durations, token, TEND_OUT_SPEC.name);
          if (ended) returnToTone(token);
          return;
        }
        sleepPhaseRef.current = 'loop';
        if (!persistent) wakeTimerRef.current = setTimeout(() => wakeUp(), SLEEP_WAKE_AFTER_MS);
        if (SLEEP_SPEC.hold) {
          setFrame(SLEEP_SPEC.frames - 1);
          return;
        }
        while (sequenceTokenRef.current === token && sleepPhaseRef.current === 'loop') {
          if (!await playFrames(SLEEP_SPEC, [SLEEP_SPEC.frames - 2, SLEEP_SPEC.frames - 1],
            [900, 900], token, SLEEP_SPEC.name)) break;
        }
      })();
    }, [characterId, clearPoseTimer, playFrames, returnToTone, wakeUp]);

    /**
     * 播放 `busy` 动作：掏出手机，接上「看手机」循环。
     *
     * 循环自身的帧推进不在这里——`busy-loop` 是循环型帧序列，推进由循环推进器接管，
     * 这里只负责把姿态切过去。
     */
    const startBusy = useCallback((onLoop?: () => void, shouldStart?: () => boolean) => {
      if (shouldStart && !shouldStart()) return;
      if (wakeUp(() => startBusy(onLoop, shouldStart))) return;
      const phase = phoneAnimationPhaseRef.current;
      // 进场或循环期间继续当前动作。
      if (phase === 'in' || phase === 'loop') {
        if (phase === 'loop') onLoop?.();
        return;
      }
      clearPoseTimer();
      // 正在收手机时，新一次看手机动作会打断退场。
      const token = ++sequenceTokenRef.current;
      walkFrameDelayMsRef.current = null;
      walkTargetFramesRef.current = null;
      phoneAnimationPhaseRef.current = 'in';
      phoneEntryFrameRef.current = 0;
      void (async () => {
        await playFrames(
          BUSY_IN_SPEC,
          BUSY_IN_FRAMES,
          BUSY_IN_SPEC.durations,
          token,
          BUSY_IN_SPEC.name,
          undefined,
          (index) => { phoneEntryFrameRef.current = index; },
          () => phoneAnimationPhaseRef.current !== 'in',
        );
        // 被打断：姿态交给打断方；它若回落（returnToTone），自会落进循环。
        if (sequenceTokenRef.current !== token || phoneAnimationPhaseRef.current !== 'in') return;
        phoneAnimationPhaseRef.current = 'loop';
        setActivePose(BUSY_LOOP_SPEC.name);
        onLoop?.();
      })();
    }, [characterId, clearPoseTimer, playFrames, setActivePose, wakeUp]);

    /** 结束看手机动作，可选择立即切换姿态或先播放收手机的动作。 */
    const stopBusy = useCallback((immediate = false) => {
      const phase = phoneAnimationPhaseRef.current;
      if (phase === 'idle' || (phase === 'out' && !immediate)) return;
      const showingPhone = isPhoneAnimation(resolveMotion(poseNameRef.current, characterId));
      if (immediate || !showingPhone) {
        phoneAnimationPhaseRef.current = 'idle';
        if (showingPhone) {
          clearPoseTimer();
          sequenceTokenRef.current += 1;
          returnToTone();
        }
        return;
      }
      phoneAnimationPhaseRef.current = 'out';
      clearPoseTimer();
      const token = ++sequenceTokenRef.current;
      walkFrameDelayMsRef.current = null;
      walkTargetFramesRef.current = null;
      // 进场还没演完就退场：从当前那一格往回倒；若已在循环态且角色自带独立 busy-out 动图则直接播 busy-out。
      const busyOutSpec = phase === 'loop' ? getMotion('busy-out', characterId) : null;
      const busyOutNative = busyOutSpec?.kind === 'animation' ? nativeMotion(busyOutSpec, characterId) : null;
      const from = phase === 'in' ? phoneEntryFrameRef.current - 1 : BUSY_IN_SPEC.frames - 1;
      const offset = Math.max(0, BUSY_IN_SPEC.frames - 1 - from);
      void (async () => {
        if (busyOutSpec?.kind === 'animation' && busyOutNative) {
          setActivePose(busyOutSpec.name);
          setFrame(0);
          await wait(busyOutNative.durationMs || totalDurationMs(busyOutSpec));
        } else {
          await playFrames(
            BUSY_IN_SPEC,
            BUSY_OUT.frames.slice(offset),
            BUSY_OUT.durations.slice(offset),
            token,
            BUSY_IN_SPEC.name,
          );
        }
        if (sequenceTokenRef.current !== token) return;
        phoneAnimationPhaseRef.current = 'idle';
        returnToTone(token);
      })();
    }, [characterId, clearPoseTimer, playFrames, returnToTone, setActivePose]);

    const startPhoneIfActive = useCallback(() => {
      startBusy(undefined, () => phoneTimerRef.current !== null && dockOff() && !dockPlanRef.current
        && presenceModeRef.current !== 'rest' && presenceModeRef.current !== 'offline');
    }, [startBusy]);

    /** 倚靠逐帧对齐可见轮廓，退出时倒放起身。 */
    const beginLean = useCallback((holdMs = leanHoldMs(), wall?: ChibiDirection,
      onHold?: () => void, onLeave?: () => void) => {
      const spec = resolveMotion('lean', characterId);
      if (spec.kind !== 'animation') return null;
      clearPoseTimer();
      const token = ++sequenceTokenRef.current;
      const out = reversePlayback(spec);
      let leftWall = false;
      const interrupted = () => sequenceTokenRef.current !== token || pressAliveRef.current || pressedRef.current ||
        positioningCoordinator.dragInFlight || speakingRef.current || !!crossPresentationRef.current.motion ||
        positioningCoordinator.peerConversationInProgress ||
        positioningCoordinator.fullscreenHidden || positioningCoordinator.fullscreenInFlight ||
        positioningCoordinator.smartPositioningInFlight || positioningCoordinator.physicsInFlight ||
        (!previewMode && !dockOff()) || leftWall;
      const done = (async () => {
        let direction = wall;
        let unlisten: UnlistenFn | undefined;
        try {
          if (!previewMode) {
            const win = getCurrentWindow();
            const [position, size, monitor] = await Promise.all([win.outerPosition(), win.outerSize(), currentMonitor()]);
            if (!monitor || interrupted()) return false;
            const walls = leanWallPositions(monitor, size.width);
            direction ??= position.x === walls.left ? 'left' : 'right';
            if (position.x !== walls[direction]) return false;
            unlisten = await win.onMoved(({ payload }) => { leftWall ||= payload.x !== position.x; });

            const source = sheetUrl(spec, characterId, direction);
            if (!await sheetLoader.load(source, true) || (await win.outerPosition()).x !== position.x || interrupted()) return false;
            const stageWidth = stageRef.current?.getBoundingClientRect().width;
            if (!stageWidth) return false;
            const windowWidth = size.width / monitor.scaleFactor;
            const stageLeft = (windowWidth - stageWidth) / 2;
            const edge = direction === 'left' ? 0 : windowWidth;
            const target = (edge - stageLeft) * 100 / stageWidth;
            const offsets = wallLeanOffsets(spec, characterId, direction, target, sheetLoader.image(source));
            if (!offsets) return false;
            leanOffsetRef.current = { token, offsets };
          }
          return await runSustainedPose(holdMs, {
            enter: () => playFrames(spec, Array.from({ length: spec.frames }, (_, i) => i), spec.durations,
              token, spec.name, direction, undefined, interrupted),
            leave: () => playFrames(spec, out.frames, out.durations, token, spec.name, direction, undefined, interrupted),
            interrupted, now: () => performance.now(), wait,
            onHold: () => {
              setLeanHoldToken(token);
              onHold?.();
            },
            onLeave: () => {
              setLeanHoldToken(null);
              onLeave?.();
            },
          });
        } catch (error) {
          console.warn('[chibi] Wall lean failed', error);
          return false;
        } finally {
          unlisten?.();
          if (leanOffsetRef.current?.token === token) leanOffsetRef.current = null;
          setLeanHoldToken(held => held === token ? null : held);
        }
      })();
      return { token, done };
    }, [characterId, clearPoseTimer, playFrames, previewMode, sheetLoader]);

    // 入场和起身共用逐帧图集。记录实际播到的帧，刚坐下一半也可以原路起身。
    const cornerSession = useRef<{
      token: number; entry: ChibiAnimationSpec; side: ChibiDirection; frame: number; leaving: boolean;
    } | null>(null);
    const leaveCornerPhone = useCallback(() => {
      const session = cornerSession.current;
      if (!session || session.token !== sequenceTokenRef.current) return false;
      if (session.leaving) return true;
      clearPoseTimer();
      session.leaving = true;
      const token = ++sequenceTokenRef.current;
      session.token = token;
      const { entry, side, frame } = session;
      const frames = Array.from({ length: frame }, (_, i) => frame - i - 1);
      const finish = () => {
        if (cornerSession.current === session) cornerSession.current = null;
        returnToTone(token);
      };
      if (!frames.length) finish();
      else void playFrames(entry, frames, frames.map(i => frameDurationMs(entry, i)),
        token, entry.name, side).then(finish);
      return true;
    }, [clearPoseTimer, playFrames, returnToTone]);

    const enterCornerPhone = useCallback(async (motion: CornerPhone, entry: ChibiAnimationSpec,
      source: string, token: number, holdMs: number) => {
      const side: ChibiDirection = motion === 'corner-phone-left' ? 'left' : 'right';
      const session = { token, entry, side, frame: 0, leaving: false };
      cornerSession.current = session;
      const frames = Array.from({ length: entry.frames }, (_, i) => i);
      const ready = await sheetLoader.load(source);
      if (sequenceTokenRef.current !== token) return;
      const entered = ready && await playFrames(entry, frames, entry.durations, token,
        entry.name, side, index => { session.frame = index; });
      if (sequenceTokenRef.current !== token) return;
      if (!entered) {
        cornerSession.current = null;
        returnToTone(token);
        return;
      }
      setActivePose(motion);
      poseTimerRef.current = setTimeout(() => {
        if (sequenceTokenRef.current === token) leaveCornerPhone();
      }, holdMs);
    }, [leaveCornerPhone, playFrames, returnToTone, setActivePose, sheetLoader]);

    /**
     * 应用一个动作名。
     *
     * 图集格位是可持续的姿态：给了时长就按时长回落。帧序列分两类——循环型（走动）
     * 的帧推进由循环推进器负责，这里只管入场与回落时长；一次性动作自带节奏，
     * 播完即回落，不受外部时长影响（调用方传 3000ms 只是想表达"持续一会儿"）。
     */
    const applyMotion = useCallback((raw: string, durationMs?: number) => {
      if (presenceModeRef.current === 'rest') return;
      const name = raw.trim().toLowerCase();
      if (!SULK_INTERRUPTS.has(name)
        && poseNameRef.current === 'sulk' && Date.now() < nextSulkDodgeAtRef.current) return;
      const spec = resolveMotion(name, characterId);
      if (spec.name === 'blink') {
        blinkRequestRef.current?.();
        return;
      }
      if (!dockOff() && dockPlanRef.current) return;
      if (peerFacingRef.current?.token === sequenceTokenRef.current
        && !PEER_SEQUENCE_INTERRUPTS.has(name)) return;
      if (phoneTimerRef.current !== null && phoneAnimationPhaseRef.current !== 'idle'
        && !PHONE_SEQUENCE_INTERRUPTS.has(name)) return;
      if ((!previewMode || (staged && name === 'talk')) && poseNameRef.current === 'thinking'
        && !THINKING_INTERRUPTS.has(name)) {
        if (name === 'thinking') {
          // A new request takes over without restarting the current thought frame.
          thinkingExitRef.current = null;
        } else if (!waitingForReplyRef.current) {
          // Keep the latest reply gesture until the thought animation has left naturally.
          if (previewMode) clearPoseTimer();
          thinkingExitRef.current = { motion: raw, durationMs };
        }
        return;
      }
      thinkingExitRef.current = null;
      const supportsTend = characterVisuals(characterId).idleRoutine === 'tend' || Boolean(characterAnimation(characterId, 'tend'));
      if (name === 'sleep' || (name === 'tend' && supportsTend)) {
        startIdleRoutine(name as 'sleep' | 'tend');
        return;
      }
      if (name === 'wake') { wakeUp(); return; }
      if (wakeUp(() => applyMotion(raw, durationMs))) return;
      if (spec.name === 'idle' && leaveCornerPhone()) return;
      // 角色未配备专属动作时不请求不存在的图集。
      if ((name === 'tend' || name === 'tend-out') && !supportsTend) return;
      if (name === 'lean') {
        const lean = beginLean(durationMs && durationMs > 0 ? durationMs : undefined);
        if (!lean) return;
        void lean.done.then(() => {
          if (!positioningCoordinator.dragInFlight) returnToTone(lean.token);
        });
        return;
      }
      clearPoseTimer();
      const token = ++sequenceTokenRef.current;
      if (raw.trim().toLowerCase() === 'busy') {
        startBusy();
        // 调用方可为看手机动作指定时长，默认循环至 stopBusy。
        if (durationMs && durationMs > 0) {
          poseTimerRef.current = setTimeout(() => stopBusy(), durationMs);
        }
        return;
      }
      if (spec.name === 'busy-loop') {
        startBusy(() => {
          poseTimerRef.current = setTimeout(() => stopBusy(), durationMs && durationMs > 0 ? durationMs : totalDurationMs(BUSY_LOOP_SPEC));
        });
        return;
      }
      if (spec.kind === 'pose') {
        setActivePose(spec.name);
        setFrame(spec.slot);
        if (durationMs && durationMs > 0) {
          poseTimerRef.current = setTimeout(() => returnToTone(token), durationMs);
        }
        return;
      }
      if (spec.loop) {
        walkFrameDelayMsRef.current = null;
        walkTargetFramesRef.current = null;
        if (isCornerPhone(spec.name)) {
          const entry = getMotion(CORNER_PHONE_ENTRY, characterId);
          const source = nativeMotion(spec, characterId)?.path;
          if (entry?.kind === 'animation' && entry.sheet && source) {
            void enterCornerPhone(spec.name, entry, source, token, durationMs || totalDurationMs(spec));
            return;
          }
        }
        // Reserve reply-waiting immediately; its frame timer waits for loading
        // below, while incoming text must still see the thinking state.
        if (spec.name === 'thinking' && (!previewMode || staged)) {
          setActivePose(spec.name);
          if (previewMode && durationMs) {
            poseTimerRef.current = setTimeout(() => {
              if (sequenceTokenRef.current === token) thinkingExitRef.current = { motion: 'idle' };
            }, durationMs);
          }
          return;
        }
        const enterLoop = () => {
          const holdMs = durationMs && durationMs > 0 ? durationMs : totalDurationMs(spec);
          if (spec.name === 'walk') {
            const frameDelayMs = totalDurationMs(spec) / spec.frames;
            const frames = Math.max(1, Math.round(holdMs / totalDurationMs(spec))) * spec.frames;
            walkTargetFramesRef.current = frames;
            walkFrameDelayMsRef.current = frameDelayMs;
            setActivePose(spec.name);
            void playWalkingFrames({ frames, frameDelayMs, cycleFrames: spec.frames,
              show: setFrame, interrupted: () => sequenceTokenRef.current !== token || pressedRef.current,
            }).then(async completed => {
              if (!completed) return;
              const returned = await playFrames(TURN_SPEC, TURN_BACK.frames, TURN_BACK.durations, token, TURN_SPEC.name,
                undefined, undefined, undefined, 'reverse');
              if (returned) returnToTone(token);
            });
            return;
          }
          setActivePose(spec.name);
          poseTimerRef.current = setTimeout(() => {
            returnToTone(token);
          }, holdMs);
        };
        const source = nativeMotion(spec, characterId, walkDirectionRef.current)?.path
          ?? sheetUrl(spec, characterId, walkDirectionRef.current);
        if (spec.name !== 'walk' && sheetLoader.isReady(source)) { enterLoop(); return; }
        void (async () => {
          await sheetLoader.load(source);
          if (sequenceTokenRef.current !== token || pressedRef.current) return;
          if (spec.name === 'walk' && poseNameRef.current !== 'walk') {
            if (!await playFrames(TURN_SPEC, TURN_IN_FRAMES, TURN_IN_DURATIONS, token, TURN_SPEC.name)) return;
          }
          enterLoop();
        })();
        return;
      }
      const frames = Array.from({ length: spec.frames }, (_, index) => index);
      // Single-frame illustrations should remain visible for the requested interaction duration.
      const durations = spec.frames === 1 && durationMs && durationMs > 0 ? [durationMs] : spec.durations;
      void (async () => {
        const completed = await playFrames(spec, frames, durations, token, spec.name);
        // hold 动作（如睡觉）播完停在末帧，不回基调。
        if (completed && !spec.hold) returnToTone(token);
      })();
    }, [beginLean, characterId, clearPoseTimer, enterCornerPhone, leaveCornerPhone, playFrames, previewMode, returnToTone, setActivePose, sheetLoader, staged, startBusy, stopBusy, startIdleRoutine, wakeUp]);

    /** 原地演示转身（不移动窗口）。 */
    const previewTurn = useCallback((direction: ChibiDirection) => {
      if (wakeUp(() => previewTurn(direction))) return;
      clearPoseTimer();
      const token = ++sequenceTokenRef.current;
      void playFrames(TURN_SPEC, TURN_IN_FRAMES, TURN_IN_DURATIONS, token, TURN_SPEC.name, direction)
        .then(async completed => {
          if (!completed) return;
          const returned = await playFrames(TURN_SPEC, TURN_BACK.frames, TURN_BACK.durations, token, TURN_SPEC.name,
            undefined, undefined, undefined, 'reverse');
          if (returned) returnToTone(token);
        });
    }, [clearPoseTimer, playFrames, returnToTone, wakeUp]);

    /** 原地演示走一圈：转身入场 → 走动 → 转身离场。 */
    const previewWalk = useCallback((direction: ChibiDirection) => {
      if (wakeUp(() => previewWalk(direction))) return;
      clearPoseTimer();
      const token = ++sequenceTokenRef.current;
      walkFrameDelayMsRef.current = null;
      walkTargetFramesRef.current = null;
      void (async () => {
        const turned = await playFrames(
          TURN_SPEC,
          TURN_IN_FRAMES,
          TURN_IN_DURATIONS,
          token,
          TURN_SPEC.name,
          direction,
        );
        if (!turned) return;
        walkTargetFramesRef.current = WALK_SPEC.frames;
        setActivePose(WALK_SPEC.name);
        const walked = await playWalkingFrames({
          frames: WALK_SPEC.frames, frameDelayMs: totalDurationMs(WALK_SPEC) / WALK_SPEC.frames,
          cycleFrames: WALK_SPEC.frames, show: setFrame,
          interrupted: () => sequenceTokenRef.current !== token || pressedRef.current,
        });
        if (!walked) return;
        const returned = await playFrames(
          TURN_SPEC,
          TURN_BACK.frames,
          TURN_BACK.durations,
          token,
          TURN_SPEC.name,
          undefined,
          undefined,
          undefined,
          'reverse',
        );
        if (returned) returnToTone(token);
      })();
    }, [clearPoseTimer, playFrames, returnToTone, setActivePose, wakeUp]);

    const previewBlink = useCallback(() => {
      blinkRequestRef.current?.();
    }, []);

    const playTurn = useCallback(async (direction: ChibiDirection, shouldAbort?: () => boolean): Promise<boolean> => {
      if (wakeUp()) return false;
      clearPoseTimer();
      const token = ++sequenceTokenRef.current;
      // 不 returnToTone：停在转身末帧（侧身），由调用方接走动或回正。
      return playFrames(
        TURN_SPEC,
        TURN_IN_FRAMES,
        TURN_IN_DURATIONS,
        token,
        TURN_SPEC.name,
        direction,
        undefined,
        shouldAbort,
      );
    }, [clearPoseTimer, playFrames, wakeUp]);

    /** 走路收尾回身：从侧身按原转身节奏倒放回正面，播完回落到 idle。 */
    const playTurnBack = useCallback(async (): Promise<boolean> => {
      if (wakeUp()) return false;
      clearPoseTimer();
      const token = ++sequenceTokenRef.current;
      // 不传 direction：沿用走动时的朝向，动图方向与转身前保持一致
      const completed = await playFrames(
        TURN_SPEC,
        TURN_BACK.frames,
        TURN_BACK.durations,
        token,
        TURN_SPEC.name,
        undefined,
        undefined,
        undefined,
        'reverse',
      );
      if (completed) returnToTone(token);
      return completed;
    }, [clearPoseTimer, playFrames, returnToTone, wakeUp]);

    /**
     * 起步走动：写好推进参数并切到走动姿态，返回本次走动的会话代号与「播完」的承诺。
     *
     * 帧间隔由 walkPlan 推导。定长走动按帧数收尾，实时避让由窗口位移结束时收尾。
     *
     * 会话代号要露出来，是因为自主漫步得和窗口滑动**并行**跑：它必须自己判断这次走动
     * 有没有被别的动作（说话/表情/用户按压）接过——token 变了就该当帧停下窗口。
     */
    const beginWalk = useCallback((
      direction: ChibiDirection,
      frames: number,
      frameDelayMs: number,
    ): { token: number; done: Promise<boolean> } => {
      if (wakeUp()) return { token: sequenceTokenRef.current, done: Promise.resolve(false) };
      clearPoseTimer();
      const token = ++sequenceTokenRef.current;
      walkTargetFramesRef.current = frames > 0 ? frames : null;
      walkFrameDelayMsRef.current = frameDelayMs > 0 ? frameDelayMs : null;
      setWalkDirection(direction);
      setActivePose(WALK_SPEC.name);
      setFrame(0);
      const done = playWalkingFrames({
        frames: Math.max(1, frames), frameDelayMs: Math.max(1, frameDelayMs), cycleFrames: WALK_SPEC.frames,
        show: setFrame, interrupted: () => sequenceTokenRef.current !== token || pressedRef.current,
      });
      return { token, done };
    }, [characterId, clearPoseTimer, setActivePose, wakeUp]);

    const playWalk = useCallback(async (
      direction: ChibiDirection,
      frames: number,
      frameDelayMs: number,
    ): Promise<boolean> => beginWalk(direction, frames, frameDelayMs).done, [beginWalk]);

    const walkWhileMoving = useCallback<ChibiPetCanvasHandle['walkWhileMoving']>(async (
      direction, frameDelayMs, move, shouldAbort,
    ) => {
      if (shouldAbort() || wakeUp()) return;
      const turning = playTurn(direction, shouldAbort);
      let token = sequenceTokenRef.current;
      let returned = false;
      try {
        if (!await turning || shouldAbort()) return;
        // Keep cycling while the window is moving, including a delayed final native write.
        ({ token } = beginWalk(direction, Infinity, frameDelayMs));
        const interrupted = () => shouldAbort() || sequenceTokenRef.current !== token ||
          pressedRef.current || pressAliveRef.current;
        // 落位是否精确只说明窗口有没有停在目标坐标（原生写入可能延迟、目标也可能被工作区夹住），
        // 不代表这次走动被打断：只要没人接管，走完就得倒放转身，否则会从侧身直接闪回正面。
        await move(interrupted);
        if (interrupted()) return;

        const turningBack = playTurnBack();
        token = sequenceTokenRef.current;
        returned = await turningBack;
      } finally {
        if (!returned && sequenceTokenRef.current === token && !pressedRef.current && !pressAliveRef.current) {
          sequenceTokenRef.current += 1;
          returnToTone();
        }
      }
    }, [beginWalk, playTurn, playTurnBack, returnToTone, wakeUp]);

    const startVerticalMove = useCallback(async (): Promise<(() => void) | null> => {
      if (wakeUp()) return null;
      clearPoseTimer();
      const token = ++sequenceTokenRef.current;
      const spec = animation('float', characterId);
      const source = nativeMotion(spec, characterId, walkDirectionRef.current)?.path
        ?? sheetUrl(spec, characterId, walkDirectionRef.current);
      const ready = await sheetLoader.load(source);
      if (!ready || sequenceTokenRef.current !== token || pressedRef.current) return null;
      walkFrameDelayMsRef.current = null;
      walkTargetFramesRef.current = null;
      thinkingExitRef.current = null;
      setFrame(0);
      setActivePose(spec.name);
      return () => {
        if (sequenceTokenRef.current !== token) return;
        sequenceTokenRef.current += 1;
        returnToTone();
      };
    }, [characterId, clearPoseTimer, returnToTone, setActivePose, sheetLoader, wakeUp]);

    const peerMotionBlocked = useCallback(() => {
      const coordinator = positioningCoordinator;
      return pressAliveRef.current || coordinator.dragInFlight || coordinator.fleeInFlight ||
        flingActiveRef.current || coordinator.gameMode || coordinator.fullscreenHidden ||
        coordinator.fullscreenInFlight || !dockOff() || presenceModeRef.current === 'rest' ||
        presenceModeRef.current === 'offline';
    }, []);

    const facePeer = useCallback(async (peer: string, direction: ChibiDirection, cancelled: () => boolean, sideOn = false, react = false) => {
      const current = peerFacingRef.current;
      if (current?.peer === peer && current.direction === direction && current.token === sequenceTokenRef.current) return;
      const interrupted = () => cancelled() || peerMotionBlocked();
      if (interrupted() || TURN_BLOCKING_POSES.has(poseNameRef.current) || wakeUp()) return;
      const spec = animation('turn', characterId);
      const { frames, durations } = quickTurnPlayback(spec.frames);
      clearPoseTimer();
      const facing = { peer, direction, token: ++sequenceTokenRef.current, shown: -1, sideOn };
      peerFacingRef.current = facing;
      const start = sideOn ? frames.length - 1 : 0;
      if (react && Math.random() < 0.5) {
        const puzzled = animation('think', characterId);
        await playFrames(puzzled, Array.from({ length: puzzled.frames }, (_, index) => index),
          puzzled.durations, facing.token, puzzled.name, undefined, interrupted);
      }
      if (sideOn) {
        // 走到对方面前时角色已经停在侧身那一格（走动收尾的 0 号格与转身末格是同一张画），
        // 原生动图没有「从末帧开演」的入口，再演一遍只会先闪一帧正面。
        facing.shown = start;
        setActivePose(WALK_SPEC.name);
        setFrame(0);
        setWalkDirection(direction);
        return;
      }
      if (!interrupted() && await playFrames(spec, frames.slice(start), durations.slice(start), facing.token, spec.name,
        direction, index => { facing.shown = start + index; }, interrupted)) return;
      if (peerFacingRef.current === facing) {
        peerFacingRef.current = null;
        if (!pressAliveRef.current && !positioningCoordinator.dragInFlight) returnToTone(facing.token);
      }
    }, [characterId, clearPoseTimer, peerMotionBlocked, playFrames, returnToTone, setActivePose, wakeUp]);

    const stopFacingPeer = useCallback((animate: boolean) => {
      const facing = peerFacingRef.current;
      peerFacingRef.current = null;
      if (!facing || facing.token !== sequenceTokenRef.current) return;
      const token = ++sequenceTokenRef.current;
      if (pressAliveRef.current || positioningCoordinator.dragInFlight) return;
      if (!animate || facing.shown < 0 || peerMotionBlocked()) {
        returnToTone(token);
        return;
      }
      const spec = animation('turn', characterId);
      const { frames, durations } = quickTurnPlayback(spec.frames);
      // 动图不能倒带：只有转完整段才有对应的倒放片段。半途散场直接回正面——
      // 拿整段倒放顶上会先把角色瞬移到侧身再转回来，比不演一次更突兀。
      if (facing.shown < frames.length - 1 && nativeMotion(spec, characterId, facing.direction)) {
        returnToTone(token);
        return;
      }
      void playFrames(spec, frames.slice(0, facing.shown + 1).reverse(), durations.slice(0, facing.shown + 1).reverse(),
        token, spec.name, facing.direction, undefined, peerMotionBlocked, 'reverse').then(() => {
        if (!pressAliveRef.current && !positioningCoordinator.dragInFlight) returnToTone(token);
      });
    }, [characterId, peerMotionBlocked, playFrames, returnToTone]);

    const walkToPeer = useCallback(async (event: PeerApproachEvent, cancelled: () => boolean) => {
      const coordinator = positioningCoordinator;
      const interrupted = () => cancelled() || peerMotionBlocked();
      if (interrupted()) return;

      // Give both windows a chance to stop their current autonomous movement before sampling.
      await wait(100);
      for (let i = 0; i < 12 && !interrupted() && (coordinator.ambientMoveInFlight || coordinator.smartPositioningInFlight); i++) {
        await wait(50);
      }
      if (interrupted() || coordinator.ambientMoveInFlight || coordinator.smartPositioningInFlight) return;
      const windows = (await getAllWindows()).filter(win => CHIBI_CHARACTER_IDS.includes(win.label));
      const rectangles = await Promise.all(windows.map(async (win): Promise<PetRect | null> => {
        try {
          if (!await win.isVisible()) return null;
          const [position, size] = await Promise.all([win.outerPosition(), win.outerSize()]);
          return { id: win.label, x: position.x, y: position.y, width: size.width, height: size.height };
        } catch { return null; }
      }));
      const peers = rectangles.filter((rect): rect is PetRect => rect !== null);
      const from = peers.find(pet => pet.id === characterId);
      const target = peers.find(pet => pet.id === event.target_id);
      if (!from || !target || interrupted()) return;
      const to = peerApproachPosition(from, target, peers, event.work_area);
      if (!to || Math.hypot(to.x - from.x, to.y - from.y) <= 3 * event.work_area.scale) return;

      const dx = to.x - from.x;
      const plan = planPeerApproach(dx, to.y - from.y, walkCycleTravelPx(characterId, dx > 0 ? 'right' : 'left'), characterId);
      let poseToken = sequenceTokenRef.current;
      let stopVertical: (() => void) | null = null;
      let walk: ReturnType<typeof beginWalk> | undefined;
      let durationMs = plan.durationMs;
      try {
        if (plan.walking) {
          const turning = playTurn(plan.direction);
          poseToken = sequenceTokenRef.current;
          if (!await turning || interrupted()) return;
          const cycleMs = WALK_SPEC.frames * plan.frameDelayMs;
          const frames = Math.min(plan.frames, Math.floor(PEER_WALK_MAX_MS / cycleMs) * WALK_SPEC.frames);
          walk = beginWalk(plan.direction, frames, plan.frameDelayMs);
          poseToken = walk.token;
          durationMs = frames * plan.frameDelayMs;
        } else if (to.y !== from.y) {
          const starting = startVerticalMove();
          poseToken = sequenceTokenRef.current;
          stopVertical = await starting;
        }
        const stopped = () => interrupted() || sequenceTokenRef.current !== poseToken;
        if (stopped()) return;
        const arrived = await runSlide({
          fromX: from.x, fromY: from.y, toX: to.x, toY: to.y, durationMs,
          linear: plan.walking, apply: (x, y) => invoke('set_window_position', { x, y }),
          shouldAbort: stopped,
        });
        if (arrived && walk && await walk.done && !stopped()) {
          const direction = target.x + target.width / 2 < to.x + from.width / 2 ? 'left' : 'right';
          await facePeer(event.target_id, direction, interrupted, direction === plan.direction);
        }
      } finally {
        stopVertical?.();
        if (sequenceTokenRef.current === poseToken && !pressAliveRef.current && !coordinator.dragInFlight) {
          sequenceTokenRef.current += 1;
          returnToTone();
        }
      }
    }, [WALK_SPEC.frames, beginWalk, characterId, facePeer, peerMotionBlocked, playTurn, returnToTone, startVerticalMove]);

    // 长按"施法召唤窗口"：与进度环同步的正向播放 + 取消倒放。
    // 会话（token/当前帧/缩放后帧时长）记在 ref，取消/完成据此从当前帧接续；
    // 自行控制帧推进，不被 pressedRef 打断（用户此时仍按着左键）。
    const castSessionRef = useRef<{ token: number; frame: number; durations: number[] } | null>(null);

    const stopCast = useCallback(() => {
      if (!castSessionRef.current) return;
      castSessionRef.current = null;
      // 停掉仍在进行的正向/倒放循环并回落到 idle（自然播完时姿态已是 idle，此处兜底）
      sequenceTokenRef.current += 1;
      returnToTone();
    }, [returnToTone]);

    const startCast = useCallback((durationMs: number) => {
      if (wakeUp(() => startCast(durationMs))) return;
      stopCast();
      clearPoseTimer();
      const token = ++sequenceTokenRef.current;
      // 每帧时长按给定总时长等比缩放：保持原作节奏，同时与进度环填充时长对齐
      const total = totalDurationMs(CAST_SPEC);
      const scale = durationMs > 0 ? durationMs / total : 1;
      const durations = CAST_SPEC.durations.map((duration) => Math.max(16, Math.round(duration * scale)));
      castSessionRef.current = { token, frame: 0, durations };
      setActivePose(CAST_SPEC.name);
      void (async () => {
        for (let index = 0; index < durations.length; index += 1) {
          if (sequenceTokenRef.current !== token) return;
          castSessionRef.current = { token, frame: index, durations };
          setFrame(index);
          await wait(durations[index]);
        }
        if (sequenceTokenRef.current !== token) return;
        castSessionRef.current = null;
        returnToTone();
      })();
    }, [characterId, clearPoseTimer, returnToTone, setActivePose, stopCast, wakeUp]);

    const cancelCast = useCallback(() => {
      const session = castSessionRef.current;
      if (!session) return;
      castSessionRef.current = null;
      const token = ++sequenceTokenRef.current; // 停掉正向循环
      // 从当前帧倒放回初始帧，节奏与正向一致
      void (async () => {
        for (let index = session.frame - 1; index >= 0; index -= 1) {
          if (sequenceTokenRef.current !== token) return;
          setFrame(index);
          await wait(session.durations[index]);
        }
        if (sequenceTokenRef.current === token) {
          returnToTone();
        }
      })();
    }, [returnToTone]);

    useImperativeHandle(ref, () => ({
      setExpression: (name, durationMs) => {
        const spec = resolveMotion(name, characterId);
        if (['remind', 'tired', 'umbrella', 'music', 'clipboard'].includes(spec.name) && (pressedRef.current
          || phoneAnimationPhaseRef.current !== 'idle' || positioningCoordinator.fleeInFlight
          || positioningCoordinator.ambientMoveInFlight || positioningCoordinator.dragInFlight || positioningCoordinator.physicsInFlight)) return;
        if (waitingForReplyRef.current && !REPLY_WAIT_INTERRUPTS.has(spec.name)) return;
        if (spec.kind === 'animation' && spec.directions) {
          setWalkDirection(/right|east|右/i.test(name) ? 'right' : 'left');
        }
        if (spec.name === 'drag') suppressClickUntilRef.current = Date.now() + 500;
        applyMotion(name, durationMs);
      },
      playMotion: (group) => {
        if (waitingForReplyRef.current) return;
        const spec = resolveMotion(group, characterId);
        if (spec.kind === 'animation' && spec.directions) {
          setWalkDirection(/right|east|右/i.test(group) ? 'right' : 'left');
        }
        applyMotion(group, previewMode && spec.kind === 'animation' && spec.name === 'thinking'
          ? (staged ? 3800 : totalDurationMs(spec)) : spec.name === 'walk' ? 1_500 : POSE_HOLD_MS);
      },
      focus: (x, y) => {
        const stage = stageRef.current;
        if (!stage) return;
        stage.style.setProperty('--gaze-x', `${Math.max(-5, Math.min(5, x * 5))}px`);
        stage.style.setProperty('--gaze-y', `${Math.max(-3, Math.min(3, y * 3))}px`);
      },
      setScale: (scale) => {
        scaleRef.current = Math.max(0.5, Math.min(2, scale));
        onScaleChange?.(scaleRef.current);
      },
      getScale: () => scaleRef.current,
      refitModel: () => {
        scaleRef.current = 1;
      },
      resetExpression: () => {
        if (leaveCornerPhone()) return;
        if (previewMode && staged && poseNameRef.current === 'thinking') {
          clearPoseTimer();
          thinkingExitRef.current = { motion: 'idle' };
          return;
        }
        if (wakeUp(() => {})) return;
        // 打断当前动作并回落到 idle：基准姿态只有 idle，没有常驻的「心情底色」，
        // 因此直接回落即可。
        clearPoseTimer();
        sequenceTokenRef.current += 1;
        returnToTone();
      },
      startBusy,
      stopBusy,
      previewWalk,
      previewTurn,
      previewBlink,
      playTurn,
      playTurnBack,
      playWalk,
      walkWhileMoving,
      startVerticalMove,
      startCast,
      cancelCast,
      stopCast,
    }), [applyMotion, cancelCast, clearPoseTimer, leaveCornerPhone, onScaleChange, previewBlink, previewMode, previewTurn, previewWalk, returnToTone, staged, startBusy, startCast, stopBusy, stopCast, playTurn, playTurnBack, playWalk, walkWhileMoving, startVerticalMove, wakeUp]);

    // Docking moves the window outside the selected monitor. The clip also
    // hides the body when another monitor occupies the neighbouring space.
    useEffect(() => {
      if (previewMode) return;
      let cancelled = false;
      phoneAnimationPhaseRef.current = 'idle';
      const moveDock = async (plan: EdgeDockPlan, x: number, y: number) => {
        setEdgeClip(dockClip(x, plan, y));
        await invoke('set_pet_dock_position', {x, y, monitorLeft: plan.left, monitorRight: plan.right,
          monitorTop: plan.top, monitorBottom: plan.bottom, epoch: dockEpochRef.current});
      };
      /** 贴边请求不成立（窗口已不在边缘）时退回完整模式，不播放任何贴边流程。 */
      const revertToFullMode = () => {
        dockPlanRef.current = null;
        requestedDockRef.current = undefined;
        dockSideRef.current = undefined;
        markEdgeSettled(false);
        setEdgeClip(undefined);
        void invoke('clear_pet_dock_clip').catch(() => {});
        useAppStore.getState().setDockState('Off');
      };
      /** 桌宠的窗口是否真的压在指定边缘之外（贴边流程的硬前置条件）。 */
      const requestSideAtEdge = (side: DockSide, x: number, y: number, width: number, height: number,
        monitor: {position: {x: number; y: number}; size: {width: number; height: number}}) => {
        const left = monitor.position.x;
        const right = monitor.position.x + monitor.size.width;
        const bottom = monitor.position.y + monitor.size.height;
        return side === 'left' ? x <= left
          : side === 'right' ? x + width >= right
          : y + height >= bottom;
      };
      let entering = false;
      const enterEdge = async () => {
        if (edgeSettledRef.current || entering) return;
        // 只认 dock:changed 带来的 epoch；没有 epoch 说明后端还没裁决，
        // 不能从屏幕中间自行开始贴边流程。
        if (dockEpochRef.current === 0) return;
        entering = true;
        try {
          const win = getCurrentWindow();
          const [position, size, monitor] = await Promise.all([win.outerPosition(), win.outerSize(), currentMonitor()]);
          if (!monitor || cancelled || dockOff()) return;
          const scale = monitor.scaleFactor;
          const stageElement = stageRef.current;
          const stage = stageElement?.getBoundingClientRect();
          const stageHeight = stage?.height ?? size.height / scale;
          const canvasHeight = stageElement?.parentElement?.getBoundingClientRect().height ?? size.height / scale;
          const edge = animation('edge', characterId);
          const dock = dockPlanRef.current ?? planScreenDock(position, size,
            {left:monitor.position.x,right:monitor.position.x+monitor.size.width,
              top:monitor.position.y,bottom:monitor.position.y+monitor.size.height,scale},
            {left:stage?.left ?? 0,top:canvasHeight-stageHeight,width:stage?.width ?? size.width/scale,height:stageHeight},
            requestedDockRef.current ?? dockSideRef.current, side => leanContactX(edge, characterId, side),
            bottomDockContactPercent(characterId));
          // 贴边流程的前提是桌宠此刻确实压在边缘上。窗口在请求与开工之间被挪回屏幕内
          // （松手后的物理回弹、别人抢先移动等）时，宁可退回完整模式，也不从屏幕中间
          // 开始播贴边动作。
          if (requestedDockRef.current && !requestSideAtEdge(dock.side, position.x, position.y,
            size.width, size.height, monitor)) {
            revertToFullMode();
            return;
          }
          const horizontal = dock.side === 'left' || dock.side === 'right';
          const facing: ChibiDirection = dock.side === 'left' ? 'left' : 'right';
          const spec = horizontal ? edge : animation(dockMotion(dock.side), characterId);
          const distance = horizontal ? dock.walkX-position.x : dock.walkY-position.y;
          const plan = planAmbientWalk(distance, undefined,
            horizontal ? walkCycleTravelPx(characterId, distance > 0 ? 'right' : 'left') : undefined,
            characterId);
          positioningCoordinator.ambientMoveInFlight = true;
          if (plan.walking && !requestedDockRef.current) {
            let stopVertical: (() => void) | null = null;
            try {
              let walked: Promise<boolean> | undefined;
              if (horizontal) {
                if (!await playTurn(facing) || cancelled) return;
                walked = beginWalk(facing, plan.frames, plan.frameDelayMs).done;
              } else { stopVertical = await startVerticalMove(); }
              const slid = await runSlide({fromX:position.x,fromY:position.y,toX:dock.walkX,toY:dock.walkY,
                durationMs:plan.durationMs,linear:plan.walking,apply:(x,y)=>invoke('set_dock_walk_position',{x,y,epoch:dockEpochRef.current}),
                shouldAbort:()=>cancelled || pressedRef.current || positioningCoordinator.dragInFlight || dockOff()});
              if (!slid || (walked && !await walked) || cancelled) return;
            } finally { stopVertical?.(); }
          }
          dockPlanRef.current = dock;
          await sheetLoader.load(sheetUrl(spec, characterId, facing));
          if (cancelled || dockOff()) return;
          const token = ++sequenceTokenRef.current;
          const {approach, settled, slideDuration} = dockEntryPlayback(spec, dock.side);
          const interrupted = () => cancelled || dockOff() || sequenceTokenRef.current !== token
            || pressedRef.current || positioningCoordinator.dragInFlight;
          const [animated, slid] = await Promise.all([
            playFrames(spec, approach.frames, approach.durations, token, spec.name, facing, undefined, interrupted),
            runSlide({fromX: requestedDockRef.current ? position.x : dock.walkX, fromY: requestedDockRef.current ? position.y : dock.walkY, toX: dock.dockX, toY: dock.dockY,
              durationMs: slideDuration, apply: (x, y) => moveDock(dock, x, y),
              shouldAbort: interrupted}),
          ]);
          // Slides can finish late when native position updates are busy; keep the last approach frame until arrival.
          if (!animated || !slid || interrupted()) return;
          if (settled.frames.length && !await playFrames(
            spec, settled.frames, settled.durations, token, spec.name, facing, undefined, interrupted)) return;
          markEdgeSettled(true);
          dockSideRef.current = undefined;
          setFrame(spec.frames - 1);
          // 落位结算：入场期间窗口越界量可能先变小（推得比贴边位姿更深时动画要把
          // 窗口收回来），后端据此才把「离开边缘」的阈值定在最终位姿上。
          void invoke('settle_pet_dock', { epoch: dockEpochRef.current }).catch(() => {});
        } catch (error) { console.warn('[presence] edge movement failed', error); }
        finally { entering = false; positioningCoordinator.ambientMoveInFlight = false; }
      };
      // 恢复完整窗口是后端的一次几何裁决：SetWindowPos 时已清掉 Win32 region，
      // 窗口停在用户手里的位置。前端只撤 CSS clip，绝不写窗口位置——否则被
      // 说话/待机打断的滑入动画会和用户抢窗口，又把刚拉起来的桌宠送回边缘。
      const settleVisibleState = async () => {
        if (cancelled || !dockOff()) return;
        await invoke('clear_pet_dock_clip').catch(() => {});
        setEdgeClip(undefined);
      };
      const enterVisibleState = async () => {
        const dock = dockPlanRef.current;
        markEdgeSettled(false);
        // 用户正把贴边桌宠拖离边缘：窗口已经跟手移动，退场动画与「拖回贴边位姿」
        // 都会和拖动抢窗口。只撤掉贴边姿态与裁剪，停在用户手里。
        if (positioningCoordinator.dragInFlight) {
          dockPlanRef.current = null;
          requestedDockRef.current = undefined;
          await invoke('clear_pet_dock_clip').catch(() => {});
          setEdgeClip(undefined);
          return;
        }
        try {
          if (dock && !cancelled) {
            const token = ++sequenceTokenRef.current;
            const spec = animation(dockMotion(dock.side), characterId);
            const {approach, settled} = dockEntryPlayback(spec, dock.side);
            // 下沿接触后还会继续下沉。回屏从保持帧的前一格起身，避免跳过扒边阶段。
            const exit = dock.side === 'bottom' && settled.frames.length
              ? {
                  frames: approach.frames.concat(settled.frames.slice(0, -1)),
                  durations: approach.durations.concat(settled.durations.slice(0, -1)),
                }
              : approach;
            // 只倒放贴边精灵：窗口位置由后端几何裁决决定，前端不再写。
            if (!await playFrames(spec, exit.frames.reverse(), exit.durations.reverse(),
              token, spec.name, dock.side === 'left' ? 'left' : 'right', undefined,
              () => cancelled || positioningCoordinator.dragInFlight || !dockOff())) return;
          }
        } finally {
          // 仍要贴边（例如取消退场后又收到贴边请求）时保留裁剪，交由下一次 enterEdge 接管。
          if (!cancelled && dockOff()) {
            dockPlanRef.current = null;
            requestedDockRef.current = undefined;
            await settleVisibleState();
          }
        }
        if (cancelled) return;
        if (restingOnDesktop) {
          clearPoseTimer(); sequenceTokenRef.current += 1; sleepPhaseRef.current = 'idle';
          startIdleRoutine('sleep', true);
        } else if (phoneTimerRef.current !== null && presenceModeRef.current !== 'offline') {
          startPhoneIfActive();
        } else if (!wakeUp()) { sequenceTokenRef.current += 1; returnToTone(); }
      };
      if (dockState !== 'Off') {
        if (!wakeUp(() => { void enterEdge(); })) void enterEdge();
      } else { void enterVisibleState().catch(console.warn); }
      return () => {
        cancelled = true;
        sequenceTokenRef.current += 1;
        // `dock:changed` raises this flag before React re-runs the effect.
        // If the dock sequence is cancelled, bails out, or its wake-up animation
        // is invalidated by the token bump above, the flag would otherwise stay
        // raised forever and the physics loop would remain hard-paused (gravity
        // silently stops). Ownership of the flag always returns to the physics loop.
        positioningCoordinator.ambientMoveInFlight = false;
      };
    }, [dockState, dockRevision, restingOnDesktop, previewMode, beginWalk, playTurn, playFrames, wakeUp, startIdleRoutine, clearPoseTimer, returnToTone, startVerticalMove, startPhoneIfActive, sheetLoader, characterId, markEdgeSettled]);

    // A hidden window can show a pending phone animation once it returns.
    useEffect(() => {
      if (!previewMode && !offline) startPhoneIfActive();
    }, [offline, previewMode, startPhoneIfActive]);

    // 仅加载当前动作；等待或缺图时维持主图集，避免空白精灵。
    useEffect(() => {
      const spec = resolveMotion(poseName, characterId);
      if (spec.kind !== 'animation') return;
      const source = sheetUrl(spec, characterId, walkDirection);
      if (!source) return;
      let cancelled = false;
      void sheetLoader.load(source).then((ready) => {
        if (cancelled) return;
        setSheetVersion((version) => version + 1);
        if (!ready) console.warn(`[ChibiPetCanvas] 动作图集加载失败，已回落主图集: ${source}`);
      });
      return () => { cancelled = true; };
    }, [characterId, poseName, walkDirection, sheetLoader]);

    useEffect(() => {
      return () => {
        sequenceTokenRef.current += 1;
        if (wakeTimerRef.current) clearTimeout(wakeTimerRef.current);
        sleepPhaseRef.current = 'idle';
        afterWakeRef.current = undefined;
        sheetLoader.clear();
      };
    }, [characterId, sheetLoader]);

    // This clock owns the staged sheet until the hand has returned to rest.
    // Changes to audio, direction or other loaded sheets must not restart it.
    const nextMotionRef = useRef(applyMotion);
    nextMotionRef.current = applyMotion;
    const stagedPath = staged && poseName === 'thinking' ? stagesPath : '';
    useEffect(() => {
      if (!stagedPath) return;
      const sheet = thinkingStages(characterId);
      if (!sheet) return;
      let cancelled = false;
      let timer: number | undefined;
      void sheetLoader.load(stagedPath).then(ready => {
        if (cancelled || poseNameRef.current !== 'thinking') return;
        if (!ready) {
          setFailedStages(stagedPath);
          return;
        }
        setSheetVersion(v => v + 1);
        const playback = createThoughtPlayback(sheet);
        const started = performance.now();
        let due = 0;
        let exiting = false;
        const tick = () => {
          if (cancelled || poseNameRef.current !== 'thinking') return;
          const pending = thinkingExitRef.current;
          const now = performance.now();
          if (now >= due || exiting !== !!pending) {
            exiting = !!pending;
            const step = playback.next(now - started, !pending ? 'wait' : pending.motion === 'idle' ? 'cancel' : 'reply');
            if (!step) {
              thinkingExitRef.current = null;
              setActivePose('idle');
              if (pending) nextMotionRef.current(pending.motion, pending.durationMs);
              return;
            }
            setFrame(step.frame);
            due = now + step.ms;
          }
          // Even a long closed-eye hold can yield immediately to incoming text.
          timer = window.setTimeout(tick, Math.min(45, Math.ceil(due - now)));
        };
        tick();
      });
      return () => {
        cancelled = true;
        window.clearTimeout(timer);
      };
    }, [characterId, stagedPath, sheetLoader, setActivePose]);

    // 循环型帧序列（走动、看手机、思考中）自推进；一次性动作由 applyMotion 自行播完。
    useEffect(() => {
      if (stagedPath) return undefined;
      const spec = getMotion(poseName, characterId);
      if (!spec || spec.kind !== 'animation' || !spec.loop) {
        return undefined;
      }
      // Native WebPs have no sheet. The browser advances their frames, but pending
      // reply gestures must still be released at the end of a logical cycle.
      const native = nativeMotion(spec, characterId, walkDirection);
      if (native && spec.name !== 'thinking') return undefined;
      if (!native && !sheetLoader.isReady(sheetUrl(spec, characterId, walkDirection))) return undefined;
      if (spec.name === 'walk' && walkTargetFramesRef.current != null) return undefined;
      setFrame(0);
      let cancelled = false;
      let timer: number | null = null;
      const frameDelay = walkFrameDelayMsRef.current;
      const targetFrames = walkTargetFramesRef.current;
      const thinking = spec.name === 'thinking';
      const phoneLoop = spec.name === 'busy-loop' && characterVisuals(characterId).busyLoopPhone !== false;
      const thinkingLoopStart = characterVisuals(characterId).thinkingLoopStart ?? 3;
      const advance = (current: number, shown: number, direction = 1) => {
        // 指定了帧数时播满即停。帧数由位移时长与帧间隔推导（不保证是周期的整数倍），
        // 停在哪一格都有可能；紧随其后的回身动画会立即接管这一格。
        if (targetFrames != null && shown >= targetFrames) return;
        timer = window.setTimeout(() => {
          if (cancelled) return;
          if (spec.name === 'walk' && walkTargetFramesRef.current != null) return;
          if (thinking && thinkingExitRef.current && current === spec.frames - 1) {
            const nextMotion = thinkingExitRef.current;
            thinkingExitRef.current = null;
            setActivePose('idle');
            applyMotion(nextMotion.motion, nextMotion.durationMs);
            return;
          }
          // One-based loop bounds: Vivian 4..9, Nana 3..9.
          // Play the intro, then ping-pong without repeating endpoints.
          if (thinking && !native && !thinkingExitRef.current) {
            if (current >= Math.min(8, spec.frames - 2)) direction = -1;
            else if (current <= thinkingLoopStart) direction = 1;
          }
          // 看手机只有八张近似关键帧；往返播放避免末帧直接跳回首帧。
          // 端点的停顿由词表时长控制，不重复端点，也不影响走路等顺序循环。
          if (phoneLoop) {
            if (current >= spec.frames - 1) direction = -1;
            else if (current <= 0) direction = 1;
          }
          // Native WebP loops play straight through. Keep the exit clock in sync
          // instead of replaying the sheet-only ping-pong segment.
          const next = thinking && !native
            ? current + (thinkingExitRef.current ? 1 : direction)
            : phoneLoop ? current + direction : (current + 1) % spec.frames;
          if (!native) setFrame(next);
          advance(next, shown + 1, direction);
        }, frameDelay ?? frameDurationMs(spec, current));
      };
      advance(0, 0);
      return () => {
        cancelled = true;
        if (timer !== null) window.clearTimeout(timer);
      };
    }, [poseName, characterId, walkDirection, sheetVersion, sheetLoader, applyMotion, setActivePose, stagedPath]);

    const freeForIdleAccent = useCallback(() => presenceModeRef.current === 'online' && isAtRest() && dockOff()
      && canBlink() && !waitingForReplyRef.current && !flingActiveRef.current
      && phoneTimerRef.current === null && !positioningCoordinator.ambientMoveInFlight
      && !positioningCoordinator.smartPositioningInFlight && !positioningCoordinator.fleeInFlight
      && !positioningCoordinator.physicsInFlight, [canBlink, isAtRest]);

    // 角落刷手机只占用一段空闲时间，独立于工作忙碌和贴边。移动后重新计时，
    // 不轮询窗口位置，也不主动把桌宠移进角落。
    const lastCornerPhone = useRef<{ motion: CornerPhone; time: number } | null>(null);
    const cornerAllowed = ambientMotionEnabled && !gameMode && presenceMode === 'online'
      && dockState === 'Off' && !pressed && !physics.airborne && !fling.active
      && !speakingRef.current && !crossPresentationRef.current.motion;
    useEffect(() => {
      if (previewMode) return;
      const playing = isCornerPhone(poseName) || poseName === CORNER_PHONE_ENTRY;
      const stop = () => {
        if (poseNameRef.current !== poseName || !dockOff() || presenceModeRef.current !== 'online') return;
        if (leaveCornerPhone()) return;
        clearPoseTimer();
        returnToTone();
      };
      if (!cornerAllowed) {
        if (playing) stop();
        return;
      }
      if ((!playing && poseName !== 'idle') || !CORNER_PHONE.some(name => getMotion(name, characterId))) return;
      const win = getCurrentWindow();
      let disposed = false;
      let revision = 0;
      let timer: number | undefined;
      const free = () => freeForIdleAccent() && phoneAnimationPhaseRef.current === 'idle'
        && sleepPhaseRef.current === 'idle' && !focusExpressionRef.current?.quiet(performance.now());
      const check = async (request: number) => {
        if (!free()) return;
        const token = sequenceTokenRef.current;
        const [position, size, monitor] = await Promise.all([win.outerPosition(), win.outerSize(), currentMonitor()]);
        if (!monitor || request !== revision) return;
        const motion = cornerPhoneAt(position, size, monitor.workArea);
        if (!motion) { lastCornerPhone.current = null; return; }
        const last = lastCornerPhone.current;
        if (last?.motion === motion && performance.now() - last.time < 90_000) return;
        const spec = getMotion(motion, characterId);
        if (spec?.kind !== 'animation' || !spec.loop) return;
        const source = nativeMotion(spec, characterId)?.path ?? sheetUrl(spec, characterId, 'left');
        if (!source) return;
        const entry = getMotion(CORNER_PHONE_ENTRY, characterId);
        const assets = [source];
        if (entry?.kind === 'animation' && entry.sheet) assets.push(sheetUrl(entry, characterId, 'left'));
        const ready = await Promise.all(assets.map(path => sheetLoader.load(path)));
        if (!ready.every(Boolean) || request !== revision || token !== sequenceTokenRef.current || !free()) return;
        lastCornerPhone.current = { motion, time: performance.now() };
        applyMotion(motion, 16_000);
      };
      const moved = () => {
        if (disposed) return;
        const request = ++revision;
        window.clearTimeout(timer);
        if (playing) return stop();
        timer = window.setTimeout(() => void check(request).catch(console.warn), 3_000);
      };
      if (!playing) moved();
      const off = win.onMoved(moved).catch(() => undefined);
      return () => {
        disposed = true;
        revision++;
        window.clearTimeout(timer);
        void off.then(unlisten => unlisten?.());
      };
    }, [cornerAllowed, previewMode, poseName, characterId, applyMotion, clearPoseTimer, freeForIdleAccent, leaveCornerPhone, returnToTone, sheetLoader]);

    // 待机点缀：静息时按间隔插播一次循环小动作（如四处张望）。
    //
    // 焦点变化只影响在线待机动作，休息、对话和交互始终优先。
    // 只避开正在说话、已有姿态或按压拖动，不打断睡眠和用户交互。
    useEffect(() => {
      if (!IDLE_ACCENT || previewMode) return undefined;
      const { intervalSecs, probability, durationMs } = IDLE_ACCENT;
      // One-shot clips play in full. A long look would outlast the second
      // gesture, so use the short listening pose for that character.
      const look = resolveMotion('look', characterId);
      const shortLook = look.name === 'look'
        && (look.kind === 'pose' || look.loop || totalDurationMs(look) <= durationMs);
      const expression = new FocusExpression(characterId, shortLook ? 'look' : 'listen');
      const offAttention = listen<Pick<AttentionCue, 'posture' | 'meeting'> | null>(
        'pet:attention', ({ payload }) => expression.observeAttention(payload, performance.now()),
      ).catch(() => undefined);
      focusExpressionRef.current = expression;
      const off = listen<FocusCue>('pet:focus', ({ payload }) => expression.observe(payload, performance.now()))
        .catch(() => undefined);
      const rhythm = new IdleAccentRhythm(intervalSecs * 1000, performance.now());
      const microLife = new MicroLife(performance.now());
      let cancelled = false;
      let timer: number | null = null;
      /** 行为导演有待办拍子时按到点时刻定时，没有时保持原来的 1s 重试节拍。 */
      const nextDelay = () => {
        const due = directorRef.current?.nextDueAt();
        if (due === undefined || due === null) return IDLE_ACCENT_RETRY_MS;
        return Math.max(80, Math.min(IDLE_ACCENT_RETRY_MS, due - Date.now()));
      };
      const arm = (delayMs: number) => {
        if (cancelled) return;
        if (timer !== null) window.clearTimeout(timer);
        timer = window.setTimeout(() => {
          timer = null;
          if (cancelled) return;
          const free = freeForIdleAccent();
          const now = performance.now();
          // 音乐停了（超过约 1s 没再收到 PCM）就把律动幅度收回，避免定格在最后一拍。
          if (lastPcmAtRef.current && now - lastPcmAtRef.current > 900) {
            lastPcmAtRef.current = 0;
            mediaGateRef.current?.reset();
            physicsLayerRef.current?.style?.setProperty('--music-bounce', '0');
          }
          // 情绪余韵的小拍子（戳后偷瞄/回正、开心回味）优先于常规待机点缀。
          const quiet = expression.quiet(now);
          if (gameMode || !dockOff() || presenceModeRef.current !== 'online'
            || !canBlink() || speakingRef.current || waitingForReplyRef.current || pressedRef.current
            || positioningCoordinator.peerConversationInProgress || positioningCoordinator.ambientMoveInFlight
            || positioningCoordinator.physicsInFlight || positioningCoordinator.fleeInFlight) {
            expression.interrupt();
          }
          const beat = directorRef.current?.next(Date.now(), free && !quiet) ?? null;
          if (beat) {
            expression.interrupt();
            applyMotion(beat.motion, beat.durationMs);
            rhythm.played(now, beat.durationMs);
            arm(nextDelay());
            return;
          }
          if (free && !quiet && mouseFollowMode !== 'off') {
            // 空闲时的视线扫视：精力越足、心情越好，看得越勤；生闷气时收敛一点。
            const affect = directorRef.current?.bias(Date.now());
            const energy = useAppStore.getState().currentMood?.energy;
            const saccade = microLife.next(now, true, {
              energy: typeof energy === 'number' ? energy / 100 : undefined,
              warm: affect?.warm,
              sullen: affect?.sullen,
            });
            if (saccade) setStageGaze(saccade.x, saccade.y);
          }
          const periodic = rhythm.ready(now, free);
          const selected = expression.next(now, free, periodic && Math.random() < probability);
          if (selected) applyMotion(selected, selected === 'lean' ? undefined : durationMs);
          if (periodic || selected) rhythm.played(now, durationMs);
          arm(nextDelay());
        }, delayMs);
      };
      arm(nextDelay());
      return () => {
        cancelled = true;
        if (timer !== null) window.clearTimeout(timer);
        void offAttention.then(unlisten => unlisten?.());
        if (focusExpressionRef.current === expression) focusExpressionRef.current = null;
        void off.then(unlisten => unlisten?.());
      };
    }, [applyMotion, canBlink, characterId, gameMode, freeForIdleAccent, mouseFollowMode, previewMode, setStageGaze]);

    useEffect(() => {
      if (previewMode) {
        const readyFrame = requestAnimationFrame(() => onReadyRef.current?.());
        return () => cancelAnimationFrame(readyFrame);
      }
      void invoke('start_cursor_tracking', { characterId: getCharacterId() ?? undefined }).catch(() => {});
      // 若此前开启了音乐律动，启动时确保后端音频捕获也处于开启状态（命令幂等）。
      void invoke<boolean>('get_music_reactive')
        .then(enabled => { if (enabled === true) return invoke('set_music_reactive', { enabled: true }); })
        .catch(() => {});
      const readyFrame = requestAnimationFrame(() => onReadyRef.current?.());
      return () => cancelAnimationFrame(readyFrame);
    }, [previewMode]);

    useEffect(() => {
      if (mouseFollowMode === 'off') {
        stageRef.current?.style.setProperty('--gaze-x', '0px');
        stageRef.current?.style.setProperty('--gaze-y', '0px');
        return;
      }
      const handleMove = (event: PointerEvent) => {
        if (!previewMode && !event.ctrlKey) return;
        const stage = stageRef.current;
        if (!stage) return;
        const nx = event.clientX / Math.max(1, window.innerWidth) - 0.5;
        const ny = event.clientY / Math.max(1, window.innerHeight) - 0.5;
        stage.style.setProperty('--gaze-x', `${(nx * 7).toFixed(2)}px`);
        stage.style.setProperty('--gaze-y', `${(ny * 4).toFixed(2)}px`);
      };
      window.addEventListener('pointermove', handleMove, { passive: true });
      return () => window.removeEventListener('pointermove', handleMove);
    }, [mouseFollowMode, previewMode]);

    useEffect(() => {
      if (previewMode) return;
      let cancelled = false;
      const unlisteners: UnlistenFn[] = [];
      const mine = (id?: string) => !id || id.toLowerCase() === characterId;
      const add = async <T,>(event: string, handler: (payload: T) => void) => {
        const unlisten = await listen<T>(event, (message) => handler(message.payload));
        if (cancelled) unlisten();
        else unlisteners.push(unlisten);
      };

      // 贴边链路的唯一前端入口。origin 决定入场方式：
      // drag / tool+Docked 从当前位置直接滑出，tool+Docking 先走到边缘，
      // entry 只确认同一轮入场的几何达标，Off 是恢复完整窗口。
      void add<{character_id: string; mode: 'Off' | 'Docking' | 'Docked'; side?: DockSide;
        epoch: number; origin?: 'drag' | 'tool' | 'entry'}>('dock:changed', p => {
        if (!mine(p.character_id) || !Number.isFinite(p.epoch)) return;
        const store = useAppStore.getState();
        if (p.mode === 'Off') {
          // 后端已推进 epoch；此后到达的旧动画采样会被 Rust 侧 accept() 丢弃。
          dockEpochRef.current = 0;
          // 已经停稳的下沿保留退场所需的图集信息，拖离和中途取消直接恢复。
          if (!edgeSettledRef.current || dockPlanRef.current?.side !== 'bottom'
            || pressedRef.current || positioningCoordinator.dragInFlight) dockPlanRef.current = null;
          requestedDockRef.current = undefined;
          dockSideRef.current = undefined;
          markEdgeSettled(false);
          setEdgeClip(undefined);
          void invoke('clear_pet_dock_clip').catch(() => {});
          store.setDockState('Off');
          return;
        }
        if (p.mode === 'Docked' && p.origin === 'entry') {
          if (p.epoch !== dockEpochRef.current || store.dockState !== 'Docking') return;
          dockSideRef.current = undefined;
          store.setDockState('Docked');
          return;
        }
        dockEpochRef.current = p.epoch;
        const side = ['left','right','bottom'].includes(p.side ?? '') ? p.side : undefined;
        if (p.mode === 'Docking') {
          // 不设 requestedDockRef：enterEdge 才会走「先走到 walkX」的分支。
          dockSideRef.current = side;
          requestedDockRef.current = undefined;
        } else {
          requestedDockRef.current = side;
          dockSideRef.current = undefined;
        }
        dockPlanRef.current = null;
        markEdgeSettled(false);
        positioningCoordinator.dragInFlight = false;
        positioningCoordinator.ambientMoveInFlight = true;
        pressedRef.current = false; pressAliveRef.current = false; setPressed(false);
        setEdgeClip(undefined);
        // 旧贴边区域可能在拖动/换边期间残留，先清掉；新 enterEdge 会按新位置重新裁剪。
        void invoke('clear_pet_dock_clip').catch(() => {});
        store.setDockState(p.mode);
        setDockRevision(revision => revision + 1);
      });
      const mayShowSpeechFeedback = () => !waitingForReplyRef.current && !pressAliveRef.current &&
        !positioningCoordinator.dragInFlight && speechDisplayMotion(poseNameRef.current, true, false) === 'talk';
      void add<{ character_id: string }>('drag:land', p => {
        if (!mine(p.character_id) || pressedRef.current || positioningCoordinator.dragInFlight
          || poseNameRef.current === 'sleep' || poseNameRef.current === 'land') return;
        if (getMotion('land', characterId)) {
          landedInFlightRef.current = wasAirborneRef.current;
          applyMotion('land');
        }
      });
      void add<{ character_id: string; generation: number; active: boolean }>('drag:fling', p => {
        if (!mine(p.character_id) || !Number.isSafeInteger(p.generation) || p.generation <= 0) return;
        setFling(previous => {
          if (p.generation < previous.generation
            || (p.generation === previous.generation && !previous.active)) return previous;
          return { generation: p.generation, active: p.active };
        });
      });
      const canReactToWork = () => !gameMode && presenceModeRef.current === 'online' && dockOff() && isAtRest()
        && !pressAliveRef.current && !waitingForReplyRef.current
        && !positioningCoordinator.dragInFlight && !positioningCoordinator.fullscreenHidden
        && !positioningCoordinator.fullscreenInFlight && !positioningCoordinator.fleeInFlight
        && sleepPhaseRef.current === 'idle' && phoneAnimationPhaseRef.current === 'idle';
      // 工作台在干活时，空闲的桌宠偶尔抬头看两眼；完成/出错各有一次带冷却的反应。
      void add<{ session_id?: string }>('coding:thinking', p => {
        if (!p?.session_id) return;
        const now = Date.now();
        if (now - lastWorkWatchAtRef.current < WORK_WATCH_COOLDOWN_MS || !canReactToWork()) return;
        lastWorkWatchAtRef.current = now;
        applyMotion('think');
      });
      void add<{ session_id?: string }>('coding:tool_call', p => {
        if (!p?.session_id) return;
        const now = Date.now();
        if (now - lastWorkWatchAtRef.current < WORK_WATCH_COOLDOWN_MS || !canReactToWork()) return;
        lastWorkWatchAtRef.current = now;
        applyMotion('look', 1600);
      });
      void add<{ session_id?: string; status?: string }>('coding:turn_done', p => {
        if (!p?.session_id || (p.status && p.status !== 'idle')) return;
        const now = Date.now();
        if (now - lastWorkDoneAtRef.current < WORK_DONE_COOLDOWN_MS || !canReactToWork()) return;
        lastWorkDoneAtRef.current = now;
        directorRef.current?.notePraise(now, 0.6);
        applyMotion('happy', 1100);
      });
      void add<{ session_id?: string; kind?: string }>('coding:error', p => {
        if (!p?.session_id || p.kind === 'canceled') return;
        const now = Date.now();
        if (now - lastWorkErrorAtRef.current < WORK_ERROR_COOLDOWN_MS || !canReactToWork()) return;
        lastWorkErrorAtRef.current = now;
        applyMotion(getMotion('tired', characterId) ? 'tired' : 'think', 1800);
      });
      // 音乐律动：后端开启系统音频捕获后推送 audio:pcm；媒体语义门控先判断当前播放的
      // 是不是音乐（视频/播客/直播/游戏不跟着摆），确认音乐才给完整律动并允许打拍，
      // 判不出来时只按音频特征给轻律动（或不动），避免把看剧当听歌。
      const musicPulse = new MusicPulse();
      const mediaGate = new MediaGate();
      mediaGateRef.current = mediaGate;
      let lastBounce = -1;
      const setMusicBounce = (value: number) => {
        const next = Math.round(Math.min(1, Math.max(0, value)) * 100) / 100;
        if (Math.abs(next - lastBounce) < 0.02) return;
        lastBounce = next;
        physicsLayerRef.current?.style?.setProperty('--music-bounce', String(next));
      };
      // 启动时查询一次当前媒体判别，后续靠 media:classified 事件更新。
      void invoke<MediaVerdictPayload>('companion_media_semantics')
        .then(payload => { if (!cancelled && payload?.kind) mediaGate.setVerdict(payload, performance.now()); })
        .catch(() => {});
      void add<MediaVerdictPayload>('media:classified', payload => {
        if (payload?.kind) mediaGate.setVerdict(payload, performance.now());
      });
      void add<number[]>('audio:pcm', samples => {
        if (presenceModeRef.current !== 'online' || !dockOff() || gameMode
          || window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
          mediaGate.reset();
          setMusicBounce(0);
          return;
        }
        const now = performance.now();
        const pulse = musicPulse.process(samples, now);
        lastPcmAtRef.current = now;
        const gate = mediaGate.process(samples, pulse, now);
        setMusicBounce(pulse.level * gate.scale);
        if (gate.allowAction && pulse.beat && pulse.level >= 0.35
          && now - lastMusicBeatAtRef.current >= 40_000
          && isAtRest() && !positioningCoordinator.ambientMoveInFlight && !positioningCoordinator.dragInFlight) {
          lastMusicBeatAtRef.current = now;
          applyMotion(getMotion('music', characterId) ? 'music' : 'happy', 3200);
        }
      });
      const NEGATIVE_EXPRESSIONS = new Set([
        'angry', 'sad', 'cry', 'crying', 'upset', 'sulking', 'pout', 'disappointed',
        'fear', 'scared', 'anxious', 'worried', 'tired', 'sleepy', 'annoyed', 'mad', 'hurt',
      ]);
      let lastReplyExpression = '';
      void add<{ character_id?: string; expression?: string }>('chat:meta', (p) => {
        if (mine(p.character_id) && p.expression) {
          lastReplyExpression = p.expression.toLowerCase();
        }
      });
      void add<{ character_id?: string; type?: string; name?: string }>('chat:inline_meta', (p) => {
        if (mine(p.character_id) && p.type === 'expression' && p.name) {
          lastReplyExpression = p.name.toLowerCase();
        }
      });
      void add<{ character_id?: string; type?: string; state?: string }>('realtime:event', (p) => {
        if (!mine(p.character_id)) return;
        if (p.type === 'ai_audio_started') {
          setAudioPlaying(true);
          if (mayShowSpeechFeedback()) applyMotion('talk');
        } else if (p.type === 'ai_audio_finished' || (p.type === 'state_changed' && p.state === 'idle')) {
          setAudioPlaying(false);
          if (mayShowSpeechFeedback()) applyMotion('idle');
        }
      });
      void add<{ character_id?: string }>('tts:started', (p) => {
        if (mine(p.character_id)) setAudioPlaying(true);
        // Audio is a display overlay; it must not cancel dragging, sleep or walking.
      });
      void add<{ character_id?: string }>('tts:finished', (p) => {
        if (mine(p.character_id)) setAudioPlaying(false);
        if (mine(p.character_id) && mayShowSpeechFeedback()) {
          if (NEGATIVE_EXPRESSIONS.has(lastReplyExpression)) {
            applyMotion('idle');
          } else {
            applyMotion('happy', 700);
          }
        }
      });
      void add<{ character_id?: string }>('tts:error', (p) => {
        if (mine(p.character_id)) setAudioPlaying(false);
        if (mine(p.character_id) && mayShowSpeechFeedback()) applyMotion('idle');
      });
      void add<{ speaker_id?: string }>('presentation:stop', p => {
        if (mine(p.speaker_id)) setAudioPlaying(false);
      });
      const waiting = new ReplyWaiting();
      const cross = crossPresentationRef.current;
      const meetings = new Map<string, {
        peer: string;
        initiator: boolean;
        preparing: boolean;
        approaching: boolean;
        ended: boolean;
        continuing: boolean;
        pendingSpeech: Set<string>;
        timer: number;
      }>();
      const meetingWith = (peer: string) => [...meetings.values()].some(meeting => meeting.peer === peer);
      const removeMeeting = (id: string, animate = true) => {
        const meeting = meetings.get(id);
        if (!meeting) return;
        window.clearTimeout(meeting.timer);
        meetings.delete(id);
        positioningCoordinator.peerConversationInProgress = meetings.size > 0;
        if (peerFacingRef.current?.peer === meeting.peer && !meetingWith(meeting.peer)) {
          stopFacingPeer(animate);
        }
      };
      const clearMeetings = (animate = true) => { for (const id of meetings.keys()) removeMeeting(id, animate); };
      const settleMeeting = (id: string) => {
        const meeting = meetings.get(id);
        if (!meeting?.ended || meeting.pendingSpeech.size > 0) return;
        if (!meeting.continuing) {
          removeMeeting(id);
          return;
        }
        window.clearTimeout(meeting.timer);
        meeting.timer = window.setTimeout(() => removeMeeting(id), PEER_CONTINUATION_GRACE_MS);
      };
      void add<PeerApproachEvent>('cross:approach', p => {
        if (p.source_id !== characterId && p.target_id !== characterId) return;
        if (meetings.has(p.stream_id)) return;
        const initiator = p.source_id === characterId;
        const meeting = {
          peer: initiator ? p.target_id : p.source_id,
          initiator,
          preparing: false,
          approaching: initiator && meetings.size === 0,
          ended: false,
          continuing: false,
          pendingSpeech: new Set([p.source_id, p.target_id]),
          timer: window.setTimeout(() => removeMeeting(p.stream_id), REPLY_THINKING_TIMEOUT_MS),
        };
        meetings.set(p.stream_id, meeting);
        positioningCoordinator.peerConversationInProgress = true;
        positioningCoordinator.abortSmartMove?.();
        if (!initiator) return;
        void (async () => {
          try {
            if (meeting.approaching) await walkToPeer(p, () =>
              !meeting.approaching || meetings.get(p.stream_id) !== meeting);
          } catch (error) {
            console.warn('[chibi] Peer approach failed', error);
          } finally {
            meeting.approaching = false;
            await getCurrentWindow().emit('cross:approach-complete', { stream_id: p.stream_id, character_id: characterId }).catch(() => {});
          }
        })();
      });
      void add<{ stream_id: string; character_id: string }>('cross:speech-finished', p => {
        if (meetings.get(p.stream_id)?.pendingSpeech.delete(p.character_id)) settleMeeting(p.stream_id);
      });
      let crossWatchdog: number | null = null;
      const clearCrossWatchdog = () => {
        if (crossWatchdog !== null) window.clearTimeout(crossWatchdog);
        crossWatchdog = null;
      };
      const refreshCross = () => {
        setCrossVersion(version => version + 1);
        clearCrossWatchdog();
        if (cross.motion) crossWatchdog = window.setTimeout(() => {
          crossWatchdog = null;
          cross.clear();
          setCrossVersion(version => version + 1);
        }, REPLY_THINKING_TIMEOUT_MS);
      };
      void add<{ stream_id: string }>('cross:approach-cancelled', p => {
        removeMeeting(p.stream_id);
        if (cross.finish(p.stream_id)) refreshCross();
      });
      type ReplyEvent = { character_id?: string; stream_id?: string; text?: string; channel?: string };
      // 思考看门狗：进入「等待回复」后若长时间没有任何终态事件，强制退出思考循环。
      // 后端卡死（抢不到 think_lock、或 think 内部死锁）时不会有任何 chat:* 事件到达，
      // 没有这个兜底，桌宠会永远循环思考动作。
      let thinkingWatchdog: number | null = null;
      const clearThinkingWatchdog = () => {
        if (thinkingWatchdog !== null) {
          window.clearTimeout(thinkingWatchdog);
          thinkingWatchdog = null;
        }
      };
      const updateWaiting = () => {
        const next = waiting.thinking;
        if (next === waitingForReplyRef.current) return;
        waitingForReplyRef.current = next;
        if (next) {
          applyMotion('thinking');
          clearThinkingWatchdog();
          thinkingWatchdog = window.setTimeout(() => {
            thinkingWatchdog = null;
            waiting.clear();
            updateWaiting();
          }, REPLY_THINKING_TIMEOUT_MS);
        } else {
          clearThinkingWatchdog();
          if (poseNameRef.current === 'thinking') applyMotion('idle');
        }
      };
      const clearPhoneTimer = () => {
        if (phoneTimerRef.current === null) return;
        window.clearTimeout(phoneTimerRef.current);
        phoneTimerRef.current = null;
      };
      void add<{ character_id: string; channel: string }>('chat:channel_activity', p => {
        if (p.character_id?.toLowerCase() !== characterId) return;
        if (p.channel === 'direct' || p.channel === 'broadcast') {
          clearPhoneTimer();
          stopBusy(true);
          return;
        }
        if (p.channel !== 'wechat') return;
        focusExpressionRef.current?.interrupt();
        clearMeetings();
        cross.clear();
        refreshCross();
        waiting.clear();
        updateWaiting();
        clearPhoneTimer();
        phoneTimerRef.current = window.setTimeout(() => {
          phoneTimerRef.current = null;
          stopBusy();
        }, PHONE_ACTIVITY_MS);
        startPhoneIfActive();
      });
      const startReply = (p: ReplyEvent) => {
        if (!mine(p.character_id) || p.channel === 'wechat') return;
        // Direct user conversation takes over; late peer chunks cannot reclaim it.
        focusExpressionRef.current?.interrupt();
        clearMeetings();
        cross.clear();
        refreshCross();
        waiting.start(p.stream_id ?? '');
        updateWaiting();
      };
      void add<ReplyEvent>('chat:waiting', startReply);
      void add<ReplyEvent>('chat:start', startReply);
      void add<ReplyEvent>('chat:chunk', (p) => {
        if (!mine(p.character_id) || p.channel === 'wechat' || !waiting.text(p.stream_id ?? '', p.text ?? '')) return;
        updateWaiting();
        applyMotion('talk');
      });
      const finishReply = (p: ReplyEvent & { expression?: string }, success = false) => {
        if (!mine(p.character_id) || p.channel === 'wechat') return;
        if (p.expression) lastReplyExpression = p.expression.toLowerCase();
        waiting.finish(p.stream_id ?? '');
        updateWaiting();
        // 仅在正向/平和情绪下触发余温表扬与 happy 微动作；生气/委屈/难过/疲惫时绝不强行笑场。
        const isNegative = NEGATIVE_EXPRESSIONS.has(lastReplyExpression);
        if (success && !isNegative) directorRef.current?.notePraise(Date.now(), 1);
        if (success && !waiting.thinking && mayShowSpeechFeedback()) {
          if (isNegative) {
            applyMotion('idle');
          } else {
            applyMotion('happy', 850);
          }
        }
      };
      void add<ReplyEvent>('chat:done', p => finishReply(p, true));
      for (const event of ['chat:error', 'chat:cancelled', 'chat:config_error', 'chat:presence_blocked', 'chat:yielded', 'chat:waiting-ended']) {
        void add<ReplyEvent>(event, p => finishReply(p));
      }
      void add<CrossPresentationEvent>('cross:start', p => {
        if (!cross.update(p)) return;
        refreshCross();
      });
      void add<{ stream_id: string }>('cross:prepare-listener', ({ stream_id: stream }) => {
        const meeting = meetings.get(stream);
        if (!meeting || meeting.preparing) return;
        meeting.preparing = true;
        meeting.approaching = false;
        void (async () => {
          const self = getCurrentWindow();
          const peer = (await getAllWindows()).find(win => win.label === meeting.peer);
          if (!peer || !await peer.isVisible()) return;
          const [ownPosition, ownSize, peerPosition, peerSize] = await Promise.all([
            self.outerPosition(), self.outerSize(), peer.outerPosition(), peer.outerSize(),
          ]);
          const offset = peerPosition.x + peerSize.width / 2 - (ownPosition.x + ownSize.width / 2);
          if (Math.abs(offset) < 1) return;
          await facePeer(meeting.peer, offset < 0 ? 'left' : 'right', () => !meetingWith(meeting.peer), false, !meeting.initiator);
        })().catch(error => console.warn('[chibi] Could not face peer', error)).finally(() => {
          if (!meeting.initiator) {
            void getCurrentWindow().emit('cross:approach-complete', { stream_id: stream, character_id: characterId }).catch(() => {});
          }
        });
      });
      void add<CrossPresentationEvent>('cross:chunk', p => {
        if (cross.update(p, true)) refreshCross();
      });
      for (const event of ['cross:done', 'cross:error']) {
        void add<CrossPresentationEvent & { conv_state?: string; should_continue?: boolean }>(event, p => {
          const finished = cross.finish(p.stream_id);
          if (finished) refreshCross();
          // 和室友聊得开心也会留下一点余温（强度不足时不触发回味动作）。
          if (event === 'cross:done' && p.conv_state !== 'preempted') {
            directorRef.current?.notePraise(Date.now(), 0.55);
          }
          if (!p.stream_id) return;
          if (event === 'cross:error' || p.conv_state === 'preempted') {
            removeMeeting(p.stream_id);
            return;
          }
          const meeting = meetings.get(p.stream_id);
          if (meeting) {
            meeting.ended = true;
            meeting.continuing = p.should_continue === true;
            settleMeeting(p.stream_id);
          }
        });
      }
      void add<{ character_id: string; online: boolean }>('character:online_changed', p => {
        if (!p.online) {
          if (mine(p.character_id)) {
            cross.clear();
            clearMeetings();
          } else {
            cross.removePeer(p.character_id);
            for (const [id, meeting] of meetings) if (meeting.peer === p.character_id) removeMeeting(id);
          }
          refreshCross();
        }
      });

      return () => {
        cancelled = true;
        unlisteners.forEach((unlisten) => unlisten());
        if (mediaGateRef.current === mediaGate) mediaGateRef.current = null;
        clearThinkingWatchdog();
        clearCrossWatchdog();
        clearPhoneTimer();
        clearMeetings(false);
        cross.clear();
        waitingForReplyRef.current = false;
      };
    }, [characterId, previewMode, applyMotion, facePeer, startPhoneIfActive, stopBusy, stopFacingPeer, walkToPeer, markEdgeSettled]);

    useEffect(() => {
      if (!ambientMotionEnabled || previewMode) return undefined;
      let cancelled = false;
      let timer: number | null = null;
      const rhythm = new RoamRhythm(desktopPhysicsEnabled, performance.now());
      let leanToken: number | undefined;
      /** 最近一次本机全屏图像分析标注出的兴趣点，以及下一次该刷新的时刻。 */
      let interest: ScreenInterestPoint[] = [];
      let interestNextAt = 0;

      // 在静息期间轻量读取全局键鼠空闲，长等待也能及时切到活跃巡游节奏。
      const arm = () => {
        if (cancelled) return;
        if (timer !== null) window.clearTimeout(timer);
        timer = window.setTimeout(() => void poll(), rhythm.nextCheckMs(performance.now()));
      };
      const poll = async () => {
        let idleSeconds: number | null = null;
        try { idleSeconds = await invoke<number | null>('get_system_input_idle_seconds'); } catch { /* 使用正常节奏 */ }
        if (cancelled) return;
        rhythm.observeInput(idleSeconds, performance.now());
        if (rhythm.ready(performance.now())) await walkOnce();
        else arm();
      };
      const scheduleNext = (retry = false, moveDurationMs = 0) => {
        rhythm.schedule(performance.now(), retry, moveDurationMs);
        arm();
      };
      const holdAtEdge = async (holdMs: number, side: ChibiDirection) => {
        if (cancelled) return;
        const lean = beginLean(holdMs, side,
          // 持续倚靠不占窗口位移锁，支撑面变化时物理仍能正常接管。
          () => { positioningCoordinator.ambientMoveInFlight = false; },
          () => { positioningCoordinator.ambientMoveInFlight = true; });
        if (!lean) return;
        leanToken = lean.token;
        const completed = await lean.done;
        leanToken = undefined;
        if (cancelled) return;
        if (completed) await playTurnBack();
        else if (!positioningCoordinator.dragInFlight) returnToTone(lean.token);
      };

      const walkOnce = async () => {
        // fleeInFlight 也在列：生气脸一播完桌宠就回到 idle，而逃离的位移可能还在跑
        // （逃离不播舞台动作，所以「姿态不是 idle」不再能替我们挡住这一趟）。
        if (
          cancelled || pressedRef.current || !isAtRest() ||
          focusExpressionRef.current?.permitsRoam(performance.now()) === false ||
          positioningCoordinator.fullscreenHidden || positioningCoordinator.fullscreenInFlight ||
          positioningCoordinator.smartPositioningInFlight || positioningCoordinator.ambientMoveInFlight ||
          (positioningCoordinator.physicsEnabled && (!positioningCoordinator.physicsLane || positioningCoordinator.physicsInFlight)) ||
          positioningCoordinator.fleeInFlight
        ) {
          scheduleNext(true);
          return;
        }
        positioningCoordinator.ambientMoveInFlight = true;
        // 只有「被占用」才值得重试；能走到判断这一步说明是主动决定不走，按静息期处理。
        let retry = false;
        let moveDurationMs = 0;
        let walkToken: number | undefined;
        try {
          const windowHandle = getCurrentWindow();
          const [position, size, monitor] = await Promise.all([
            windowHandle.outerPosition(),
            windowHandle.outerSize(),
            currentMonitor(),
          ]);
          if (cancelled) return;
          if (!monitor) {
            retry = true;
            return;
          }

          // Read visible peers only when planning a walk, without another polling timer.
          const peerWindows = (await getAllWindows()).filter(peer =>
            peer.label !== windowHandle.label && CHIBI_CHARACTER_IDS.includes(peer.label));
          const peers = (await Promise.all(peerWindows.map(async (peer): Promise<PetRect | null> => {
            try {
              if (!await peer.isVisible()) return null;
              const [pos, bounds] = await Promise.all([peer.outerPosition(), peer.outerSize()]);
              return { id: peer.label, x: pos.x, y: pos.y, width: bounds.width, height: bounds.height };
            } catch { return null; } // A peer may close while its geometry is being read.
          }))).filter((peer): peer is PetRect => peer !== null);
          if (cancelled || positioningCoordinator.dragInFlight || crossPresentationRef.current.motion || !isAtRest()) {
            retry = true;
            return;
          }
          const margin = EDGE_MARGIN_PX * monitor.scaleFactor;
          const inset = desktopPhysicsEnabled ? 0 : margin;
          const area = monitor.workArea;
          const physicsLane = positioningCoordinator.physicsLane;
          const wallPositions = leanWallPositions(monitor, size.width);
          const lane = ambientLane(
            { id: characterId, x: position.x, y: position.y, width: size.width, height: size.height },
            peers,
            Math.max(area.position.x + inset, physicsLane?.minX ?? -Infinity),
            Math.min(area.position.x + area.size.width - size.width - inset, physicsLane?.maxX ?? Infinity),
            margin,
          );
          const jumpControls = desktopPhysicsEnabled ? positioningCoordinator.roamJump : null;
          if (jumpControls && lane.maxX - lane.minX < MIN_ROAM_TRAVEL_PX) {
            const jump = jumpControls.find();
            if (jump && jumpControls.request(jump.roofId, () => !cancelled && !pressedRef.current && isAtRest())) {
              if (Math.abs(jump.targetX - position.x) > .5) setWalkDirection(jump.targetX < position.x ? 'left' : 'right');
              return;
            }
          }
          // 偶尔用本机全屏图像分析标注一次「值得看一眼」的位置（不联网、不调模型）。
          // 只在重力模式跑：非重力模式下智能避让已经在做同一种截图，别重复捕获。
          const clock = performance.now();
          if (desktopPhysicsEnabled && clock >= interestNextAt) {
            try {
              const result = await invoke<{ points?: ScreenInterestPoint[]; busy?: boolean }>(
                'find_screen_interest_points',
              );
              if (cancelled) return;
              if (result.busy) {
                interestNextAt = performance.now() + INTEREST_BUSY_RETRY_MS;
              } else {
                interestNextAt = performance.now() + INTEREST_REFRESH_MIN_MS
                  + Math.random() * INTEREST_REFRESH_RANGE_MS;
                // 巡游是沿当前支撑面横向走的，只保留当前显示器上的兴趣点。
                const left = area.position.x;
                const right = left + area.size.width;
                interest = (result.points ?? []).filter(point =>
                  point.x + point.width / 2 >= left && point.x + point.width / 2 <= right);
              }
            } catch {
              interest = [];
              interestNextAt = performance.now() + INTEREST_BUSY_RETRY_MS;
            }
            if (cancelled || !isAtRest()) return;
          }
          // 开心余韵：更愿意待在附近，步子也更轻快。
          const warm = directorRef.current?.bias(Date.now()).warm === true;
          // 一趟行动的意图由纯函数决定（巡逻 / 靠墙 / 闲逛 / 张望 / 围观兴趣点），这里只负责执行。
          const lean = resolveMotion('lean', characterId);
          const roam = planRoam({
            x: position.x, ...lane, gravity: desktopPhysicsEnabled, interest, warm,
            // 站台、任务栏和同伴占位都会限制可走区间，只有显示器边缘可以倚靠。
            walls: {
              left: lean.kind === 'animation' && lane.walls.left && Math.round(lane.minX) === wallPositions.left && leanContactX(lean, characterId, 'left') !== null,
              right: lean.kind === 'animation' && lane.walls.right && Math.round(lane.maxX) === wallPositions.right && leanContactX(lean, characterId, 'right') !== null,
            },
          });
          const targetX = roam.targetX;
          const dx = targetX - position.x;

          // 原地巡礼：不挪窗口，只播一段「四处张望」。
          if (roam.intent === 'lookout') {
            if (roam.gesture) applyMotion(roam.gesture.motion, roam.gesture.durationMs);
            return;
          }

          // 重力模式跳跃：优先在有可达窗口顶边时跳上去，同时保留支撑面弧跳和原地小跳。
          if (roam.intent === 'jump') {
            if (jumpControls) {
              const preferRoof = Math.random() < 0.65;
              const roofJump = preferRoof ? jumpControls.find() : null;
              if (roofJump && jumpControls.request(roofJump.roofId, () => !cancelled && !pressedRef.current && isAtRest())) {
                if (Math.abs(roofJump.targetX - position.x) > .5) setWalkDirection(roofJump.targetX < position.x ? 'left' : 'right');
                return;
              }
              const hop = jumpControls.findHop?.(roam.direction, Math.random() < 0.35) ?? null;
              if (hop && jumpControls.requestHop?.(hop, () => !cancelled && !pressedRef.current && isAtRest())) {
                if (Math.abs(hop.targetX - position.x) > .5) setWalkDirection(hop.targetX < position.x ? 'left' : 'right');
                else setWalkDirection(roam.direction);
                return;
              }
              const fallbackRoof = !preferRoof ? jumpControls.find() : null;
              if (fallbackRoof && jumpControls.request(fallbackRoof.roofId, () => !cancelled && !pressedRef.current && isAtRest())) {
                if (Math.abs(fallbackRoof.targetX - position.x) > .5) setWalkDirection(fallbackRoof.targetX < position.x ? 'left' : 'right');
                return;
              }
            }
            if (roam.gesture) applyMotion(roam.gesture.motion, roam.gesture.durationMs);
            return;
          }

          if (!roam.edge && Math.abs(dx) < WALK_DISTANCE_MIN_PX) return;

          // 时长与步数都由距离推（walkPlan）：走多远就花多久，腿摆一格地面挪一格。
          const plan = planAmbientWalk(dx, warm ? 1.08 : undefined, walkCycleTravelPx(characterId, dx > 0 ? 'right' : 'left'), characterId);
          const nextDirection: ChibiDirection = dx === 0 ? roam.direction : plan.direction;

          // 先看后动：动身前先朝目标方向看一小拍，再转身起步。
          const glance = planGlance(nextDirection);
          setStageGaze(glance.x, glance.y);
          await wait(glance.durationMs);
          if (cancelled || pressedRef.current || !isAtRest()
            || positioningCoordinator.dragInFlight || positioningCoordinator.fleeInFlight
            || crossPresentationRef.current.motion || positioningCoordinator.peerConversationInProgress) {
            setStageGaze(0, 0);
            return;
          }
          setStageGaze(0, 0);

          const turning = playTurn(nextDirection);
          const turnToken = sequenceTokenRef.current;
          const turned = await turning;
          if (!turned || cancelled) return;
          if (crossPresentationRef.current.motion || positioningCoordinator.peerConversationInProgress || positioningCoordinator.dragInFlight) {
            returnToTone(turnToken);
            return;
          }

          // 走动与窗口滑动并行、共用同一条时长轴（frames × frameDelayMs === durationMs）。
          const walkStartedAt = performance.now();
          const walk = plan.walking ? beginWalk(nextDirection, plan.frames, plan.frameDelayMs) : null;
          walkToken = walk?.token ?? sequenceTokenRef.current;
          const slid = dx === 0 || await runSlide({
            fromX: position.x,
            fromY: position.y,
            toX: targetX,
            toY: position.y,
            durationMs: plan.durationMs,
            linear: plan.walking,
            apply: (x, y) => invoke('set_window_position', { x, y }),
            shouldAbort: () =>
              cancelled || pressedRef.current || positioningCoordinator.dragInFlight ||
              speakingRef.current || positioningCoordinator.fullscreenHidden || positioningCoordinator.fullscreenInFlight ||
              positioningCoordinator.physicsInFlight ||
              positioningCoordinator.peerConversationInProgress || !!crossPresentationRef.current.motion || sequenceTokenRef.current !== walkToken,
          });
          if (dx !== 0) moveDurationMs = Math.max(0, performance.now() - walkStartedAt);
          // 手按住时可能只想点击。结束巡游姿态，已接管的表情由 token 保留。
          if (!slid || (walk && !await walk.done)) {
            if (!cancelled) returnToTone(walkToken);
            return;
          }
          if (cancelled || positioningCoordinator.peerConversationInProgress) {
            if (!positioningCoordinator.dragInFlight) returnToTone(walkToken);
            return;
          }
          // 走完这一步再确认有没有和谁挤到一起：两边同时在动时路线会失效，
          // 撞上就上报相遇，并根据接触方向播放落地或晕眩。
          const landed: PetRect = { id: characterId, x: targetX, y: position.y, width: size.width, height: size.height };
          const bumped = touchingPeer(landed, peers, 2 * monitor.scaleFactor);
          if (bumped) {
            void invoke('peer_proximity_event', {
              characterId, peerId: bumped.id, kind: 'bump',
            }).catch(() => {});
            if (touchesBottom(landed, bumped)) {
              if (getMotion('land', characterId)) applyMotion('land');
            } else {
              applyMotion('dizzy', 1400);
            }
            await wait(600);
            return;
          }
          // 这一趟正好停在室友身边：打个招呼（破冰），而不是擦肩而过。
          // 只在上门那一次触发，站着不动不会反复打扰；是否开口由后端决定。
          const greetPeer = positioningCoordinator.peerConversationInProgress
            ? null
            : greetablePeer(landed, peers, size.width * 1.1);
          if (greetPeer) {
            const greeting = await invoke<{ accepted?: boolean }>('peer_proximity_event', {
              characterId, peerId: greetPeer.id, kind: 'greet',
            }).catch(() => null);
            if (cancelled) return;
            if (greeting?.accepted) {
              // 后端会发出 cross:approach，由那套走位把两人摆正并开始对话；
              // 这里只做个应声的小动作就交还窗口所有权。
              applyMotion('happy', 1200);
              return;
            }
          }
          if (roam.edge && roam.gesture) {
            // 靠墙：保持面向边界倚靠，停够时长后再回身回正。
            await holdAtEdge(roam.gesture.durationMs, roam.direction);
          } else {
            await playTurnBack();
            if (roam.gesture && !positioningCoordinator.peerConversationInProgress) applyMotion(roam.gesture.motion, roam.gesture.durationMs);
          }
        } catch {
          // 智能避让仍是权威；自主漫步只是可选的舞台调度，出错就安静跳过这一趟。
          retry = true;
          if (walkToken !== undefined && !cancelled && !positioningCoordinator.dragInFlight) returnToTone(walkToken);
        } finally {
          positioningCoordinator.ambientMoveInFlight = false;
          scheduleNext(retry, moveDurationMs);
        }
      };

      timer = window.setTimeout(() => void poll(), 0);
      return () => {
        cancelled = true;
        if (timer !== null) window.clearTimeout(timer);
        if (leanToken !== undefined && sequenceTokenRef.current === leanToken) {
          sequenceTokenRef.current += 1;
          if (!positioningCoordinator.dragInFlight) returnToTone();
        }
        setStageGaze(0, 0);
        positioningCoordinator.ambientMoveInFlight = false;
      };
    }, [ambientMotionEnabled, applyMotion, beginLean, beginWalk, characterId, desktopPhysicsEnabled, isAtRest, playTurn, playTurnBack, previewMode, returnToTone, setStageGaze]);

    useEffect(() => () => {
      clearPoseTimer();
      if (clickTimerRef.current) clearTimeout(clickTimerRef.current);
      // 卸载即作废「逃离占着舞台」这件事，否则智能避让会被一条永远不会清的标志永久拦住
      positioningCoordinator.fleeInFlight = false;
      fleeingRef.current = false;
    }, [clearPoseTimer]);

    /**
     * 取走并清掉待判定的单击定时器。
     *
     * 返回值就是「这一下本来在等第二下」——即这是一次双击。点击处理里三处都要问
     * 同一件事（要不要开快捷聊天、要不要按双击上报），所以只留一个取用口。
     */
    const takePendingClick = useCallback((): boolean => {
      if (!clickTimerRef.current) return false;
      clearTimeout(clickTimerRef.current);
      clickTimerRef.current = null;
      return true;
    }, []);

    /**
     * 用户是不是**抓住了**桌宠（而不是在连点）。
     *
     * 逃离的中止条件不能只看「手在不在上面」：连点的时候每一下都把手按上去，而滑动
     * 每 32ms 问一次，真手按一下 60~120ms——于是几乎每一帧都问到「有人按着」，整段
     * 位移在第一帧就被掐死（真机症状：生气脸照播、窗口一动不动）。点一下是逗它，
     * 按住才是抓它：只有持续按过 `FLEE_TAKEOVER_HOLD_MS` 才算把窗口抢回去。
     */
    const isHoldingPet = useCallback(
      () => pressAliveRef.current && Date.now() - pressStartedAtRef.current >= FLEE_TAKEOVER_HOLD_MS,
      [],
    );

    /**
     * 窗口是不是已经归用户了 —— 逃离据此让位。
     *
     * 两个信号缺一不可：
     * - `isHoldingPet`：手指按在**桌宠身上**够久。这是画布看得见的那一半。
     * - `dragInFlight`：App 已经把窗口拖起来了。窗口一旦滑开，光标就落到桌宠旁边的
     *   透明区上，再按下去 mousedown 走的是**背景层**、画布根本收不到——所以按住
     *   背景把人挤走这一半只能由 App 记在协调器上。少了它，位移会一边被拖动钉回
     *   原地、一边继续往前写，桌宠来回抖。
     */
    const userTookWindow = useCallback(
      () => isHoldingPet() || positioningCoordinator.dragInFlight,
      [isHoldingPet],
    );

    /**
     * 戳烦了的「逃离」：把窗口挪到远处一个随机落点。
     *
     * **只动窗口，不播任何舞台动作**（不转身、不迈步、不回身）——舞台上那套会盖掉
     * 生气脸，用户戳了四下想看的是「它生气了」，不该只看到一个背影。详见 `chibi/fleeTrack`。
     *
     * 编排本身在 `chibi/fleeTrack`（可单测），这里只负责三件事：占地（宣告窗口归我）、
     * 把真实环境接上、收尾时把地还回去。
     */
    const dodgePointer = useCallback(async (preferredDirection?: ChibiDirection) => {
      if (fleeingRef.current) return; // 一趟还没跑完，不叠第二趟
      // 全屏隐藏/正在隐藏时桌宠已经退到角落，再挪它会和隐藏动画抢窗口
      if (positioningCoordinator.fullscreenHidden || positioningCoordinator.fullscreenInFlight) {
        return;
      }
      fleeingRef.current = true;
      positioningCoordinator.fleeInFlight = true;
      // 避让可能正把窗口拖向别处：逃离要独占窗口，先把它按停，免得两个写手互相盖
      positioningCoordinator.abortSmartMove?.();

      const env: FleeEnv = {
        readGeometry: async () => {
          if (previewMode) return PREVIEW_FLEE_GEOMETRY;
          const handle = getCurrentWindow();
          const [position, size, monitor] = await Promise.all([
            handle.outerPosition(),
            handle.outerSize(),
            currentMonitor(),
          ]);
          if (!monitor) return null;
          return {
            fromX: position.x,
            fromY: position.y,
            windowWidth: size.width,
            monitorX: monitor.position.x,
            monitorWidth: monitor.size.width,
            marginPx: EDGE_MARGIN_PX,
          };
        },
        // 预览页没有窗口可移：时间轴照跑，但采样点记进 `window.__chibiFleeTrace__`、
        // 计划落点记进 `window.__chibiFleePlan__` 而不是下发给 Tauri —— 验收脚本据此
        // 断言「最后一个采样点就是 planFlee 抽出的那个落点」（掐死与跑完在这里是两回事）。
        //
        // 姿态代号会随点击反应或聊天表情变化，窗口的控制权仍由 userTookWindow 判定。
        //
        // 中止条件只有 `userTookWindow`（按住够久 / 拖动会话已经开起来）与组件卸载。真正的
        // 「两个写手」由 `positioningCoordinator.fleeInFlight` 拦住：智能避让与自主漫步
        // 都得让路，App 那边也据此延后开启窗口拖动（见 handleBackgroundMouseDown）。
        slide: (from, to, durationMs, shouldAbort) => {
          if (previewMode) {
            window.__chibiFleePlan__ = {
              fromX: from.x, fromY: from.y, toX: to.x, toY: to.y, durationMs,
            };
          }
          return runSlide({
            fromX: from.x,
            fromY: from.y,
            toX: to.x,
            toY: to.y,
            durationMs,
            apply: previewMode
              ? (x, y) => {
                  (window.__chibiFleeTrace__ ??= []).push({ x, y, t: Math.round(performance.now()) });
                }
              : (x, y) => {
                  void invoke('set_window_position', { x, y }).catch(() => {});
                },
            shouldAbort,
          });
        },
        wait,
      };

      try {
        await runFlee(env, {
          minDistancePx: FLEE_MIN_DISTANCE_PX,
          maxDistancePx: FLEE_MAX_DISTANCE_PX,
          angerBeatMs: FLEE_ANGER_BEAT_MS,
          preferredDirection,
          shouldAbort: () => !fleeingRef.current || userTookWindow()
            || positioningCoordinator.fullscreenInFlight || positioningCoordinator.fullscreenHidden,
        });
      } catch {
        // 逃离只是舞台调度：出错就安静收场，姿态交给下一个动作（同自主漫步）
      } finally {
        positioningCoordinator.fleeInFlight = false;
        fleeingRef.current = false;
      }
    }, [previewMode, userTookWindow]);

    const reactToDissatisfaction = useCallback((direction?: ChibiDirection, onset = false) => {
      const now = Date.now();
      const coordinator = positioningCoordinator;
      if (now < nextSulkDodgeAtRef.current || fleeingRef.current || poseNameRef.current === 'sulk'
        || useAppStore.getState().dockState !== 'Off'
        || presenceModeRef.current !== 'online' || coordinator.dragInFlight
        || coordinator.fullscreenHidden || coordinator.fullscreenInFlight
        || coordinator.physicsInFlight || coordinator.ambientMoveInFlight
        || coordinator.peerConversationInProgress || waitingForReplyRef.current
        || sleepPhaseRef.current !== 'idle' || phoneAnimationPhaseRef.current !== 'idle'
        || pressAliveRef.current || speakingRef.current) return;
      // 真的开始闹别扭时才记入余韵：偷瞄与回正跟着这次反应排期。
      directorRef.current?.notePoke(now, onset);
      hoverDodgeDirectionRef.current = null;
      nextSulkDodgeAtRef.current = now + SULK_DODGE_COOLDOWN_MS;
      const sulk = resolveMotion('sulk', characterId);
      applyMotion(nativeMotion(sulk, characterId) ? 'sulk' : 'angry');
      void dodgePointer(direction);
    }, [applyMotion, characterId, dodgePointer]);

    useEffect(() => {
      const direction = hoverDodgeDirectionRef.current;
      if (moodDissatisfied && direction) reactToDissatisfaction(direction);
    }, [moodDissatisfied, reactToDissatisfaction]);

    /** 连戳到阈值就立即反应，单击仍等待双击判定。 */
    const handleClick = () => {
      focusExpressionRef.current?.interrupt();
      if (presenceModeRef.current === 'rest' || !dockOff()) return;
      if (scalePressRef.current || Date.now() < suppressClickUntilRef.current) return;
      wakeUp();
      // 窗口发生过实际拖动时，mouseup 后浏览器仍可能补发 click；该 click 不应触发台词。
      if (Date.now() < suppressClickUntilRef.current) return;
      playTapFeedback();
      const now = Date.now();
      const previous = recentTapTimesRef.current[recentTapTimesRef.current.length - 1];
      const recent = recentTapTimesRef.current.filter(at => now - at < 5000);
      recent.push(now);
      recentTapTimesRef.current = recent;
      const metrics: PetInteractionMetrics = {
        clickCount: recent.length, windowMs: 5000,
        intervalMs: previous === undefined ? undefined : now - previous,
        pressDurationMs: lastPressDurationRef.current,
      };
      lastPressDurationRef.current = undefined;
      const director = directorRef.current;
      const tolerance = director?.pokeTolerance(now) ?? 1;
      const { annoyed, onset } = tapLedgerRef.current.note(now, tolerance);
      const doubleClick = takePendingClick();

      // 闪避尚未结束时保留当前动作。
      if (fleeingRef.current) {
        if (doubleClick) onOpenQuickChat?.();
        return;
      }

      // 连戳引发一小段玩闹反应，账本到期后自然恢复。
      if (onset) {
        reactToDissatisfaction(hoverDodgeDirectionRef.current ?? undefined, true);
        onInteraction?.('rough_click', metrics);
        if (doubleClick) onOpenQuickChat?.();
        return;
      }

      if (annoyed) {
        // 还在气头上又被戳了一下：余韵继续往后推，等手停下才肯偷瞄。
        director?.notePoke(now, false);
        if (doubleClick) onOpenQuickChat?.();
        return;
      }

      if (doubleClick) {
        applyMotion('talk', 700);
        onInteraction?.('double_click', metrics);
        onOpenQuickChat?.();
        return;
      }

      clickTimerRef.current = setTimeout(() => {
        clickTimerRef.current = null;
        const at = Date.now();
        const current = directorRef.current;
        const bias = current?.bias(at);
        if (bias?.sullen) {
          // 气还没全消时被轻轻摸一下：当作被哄，哼一声（smug）就消气。
          current?.noteGentleTouch(at, true);
          nextSulkDodgeAtRef.current = 0;
          applyMotion('smug');
          onInteraction?.('single_click', metrics);
          return;
        }
        current?.noteGentleTouch(at, false);
        const reaction = pickTapReaction(characterId, bias?.warm === true);
        if (reaction) applyMotion(reaction);
        onInteraction?.('single_click', metrics);
      }, 230);
    };

    const handleWheel = (event: ReactWheelEvent<HTMLDivElement>) => {
      if (!event.ctrlKey) return;
      event.preventDefault();
      cancelScaleHold();
      const delta = event.deltaY < 0 ? 0.08 : -0.08;
      const next = Math.max(0.6, Math.min(1.8, scaleRef.current + delta));
      scaleRef.current = next;
      onScaleChange?.(next);
    };

    /**
     * 精灵的最终样式。
     *
     * 帧序列图集可用时按帧序列取格；不可用时退回主图集的 `idle` 格位——帧序列的
     * `frame` 序号在主图集里没有意义，拿它去定位只会取到无关的一格。
     */
    // Both frontend gravity and backend inertial flings use atlas slot 3 (drag).
    // Keep impact animations visible through the rebound and speech.
    const physicalMotion = (physics.airborne || fling.active) && poseName !== 'land' && poseName !== 'dizzy' && !positioningCoordinator.dragInFlight ? 'drag' : poseName;
    // Trigger character-specific landing animation when returning to ground after drag/fling/fall.
    const airborneOrDragged = physics.airborne || fling.active || poseName === 'drag';
    useEffect(() => {
      const wasAirborne = wasAirborneRef.current;
      wasAirborneRef.current = airborneOrDragged;
      if (!wasAirborne || airborneOrDragged || previewMode) return;
      if (landedInFlightRef.current) {
        landedInFlightRef.current = false;
        return;
      }
      if (poseName === 'land' || poseName === 'dizzy' || poseName === 'sleep' || pressedRef.current || !dockOff()) return;
      if (getMotion('land', characterId)) {
        applyMotion('land');
      }
    }, [airborneOrDragged, applyMotion, characterId, dockOff, poseName, previewMode]);
    // Incoming text/audio must not hide the remaining thought exit frames.
    const isDocked = dockState !== 'Off' && edgeSettled;
    const displayMotion = isDocked ? dockMotion(dockPlanRef.current?.side ?? 'right')
      : physicalMotion === 'thinking' ? 'thinking'
      : speechDisplayMotion(physicalMotion, speakingRef.current, pressed, crossPresentationRef.current.motion);
    // 底边贴边沿用默认比例，窗口与素材接触线对齐。
    const bottomDocked = dockState !== 'Off' && dockPlanRef.current?.side === 'bottom';
    const activeSpec = displayMotion === 'thinking' && stagedPath && stages
      ? stages : resolveMotion(displayMotion, characterId);
    const facingNow = peerFacingRef.current?.token === sequenceTokenRef.current;
    // 侧身对望有两种站位：原生转身播完停在单次动图的末帧（姿态仍是 turn），
    // 已经走动的则直接沿用走动收尾的侧身格（姿态是 walk 的第 0 格）。
    const sideOnHold = peerFacingRef.current?.sideOn === true
      && activeSpec.kind === 'animation' && activeSpec.name === 'walk' && frame === 0;
    const peerSpeaking = !pressed && facingNow && (audioPlaying || crossPresentationRef.current.motion === 'talk')
      && (sideOnHold || (activeSpec.kind === 'animation' && activeSpec.name === 'turn' && frame === activeSpec.frames - 1));
    const wallLean = activeSpec.kind === 'animation' && activeSpec.name === 'lean'
      && leanOffsetRef.current?.token === sequenceTokenRef.current
      ? leanOffsetRef.current.offsets[frame]
      : undefined;
    const activeSheet =
      activeSpec.kind === 'animation'
        ? sheetUrl(activeSpec, characterId, walkDirection)
        : null;
    const nativeSpec = activeSpec.kind === 'pose'
      ? nativeMotion(activeSpec, characterId)
      : nativeRole !== 'off'
      && walkFrameDelayMsRef.current == null && walkTargetFramesRef.current == null
      ? nativeMotion(activeSpec, characterId, walkDirection, nativeRole === 'reverse' ? 'reverse' : null)
      : null;
    const nativePath = nativeSpec?.path ?? null;
    useEffect(() => {
      if (!nativePath) return;
      const image = new Image();
      image.onload = () => setReadyNative(nativePath);
      image.onerror = () => setReadyNative(previous => previous === nativePath ? null : previous);
      image.src = nativePath;
      return () => {
        image.onload = null;
        image.onerror = null;
        image.src = '';
      };
    }, [nativePath]);
    useEffect(() => {
      if (!autoDockWhenFocused || previewMode) return;
      let cancelled = false;
      let timer: number | null = null;
      const schedule = () => {
        if (cancelled) return;
        timer = window.setTimeout(() => void tick(), AUTO_DOCK_POLL_MS);
      };
      const tick = async () => {
        if (cancelled) return;
        let cue: AttentionCue | null = null;
        try { cue = await invoke<AttentionCue>('get_pet_attention_cue'); } catch {}
        if (cancelled) return;
        const currentDock = useAppStore.getState().dockState;
        const docked = currentDock !== 'Off';
        if (!docked) autoDockedRef.current = null;
        const step = stepAutoDock(autoDockTrackRef.current, cue, {
          docked,
          dockedByUs: autoDockedRef.current !== null,
          dockedForMs: autoDockedRef.current ? Date.now() - autoDockedRef.current.since : 0,
        });
        autoDockTrackRef.current = step.track;
        if (step.action === 'dock' && isAtRest()) {
          try {
            if (await invoke('auto_dock_pet')) autoDockedRef.current = { since: Date.now() };
          } catch {}
        } else if (step.action === 'undock' && currentDock === 'Docked') {
          autoDockedRef.current = null;
          try { await invoke('undock_pet_to_screen'); } catch {}
        }
        schedule();
      };
      schedule();
      return () => {
        cancelled = true;
        if (timer !== null) window.clearTimeout(timer);
      };
    }, [autoDockWhenFocused, previewMode, isAtRest]);
    const playingNative = nativeSpec !== null && nativePath !== null
      && (readyNative === nativePath || sheetLoader.isReady(nativePath));
    const idleFrameStyle = idleSheet && sheetLoader.isReady(idleSheet)
      ? { backgroundImage: `url('${idleSheet}')`, backgroundSize: '100% 100%', backgroundPosition: '0% 0%' }
      : frameStyle(IDLE_SPEC, IDLE_SLOT, characterId, walkDirection);
    const activeFrameStyle = frameStyle(activeSpec, activeSpec.kind === 'pose' ? activeSpec.slot : frame, characterId, walkDirection);
    const mirrorNative = activeSpec.kind === 'animation' && !activeSpec.directions
      && Number.parseFloat(activeFrameStyle.scale ?? '1') < 0;
    const spriteFrameStyle = playingNative
      ? { backgroundImage: 'none', backgroundSize: '100% 100%', backgroundPosition: '0% 0%',
          ...(activeSpec.kind === 'pose'
            ? { scale: activeFrameStyle.scale, translate: activeFrameStyle.translate, transformOrigin: activeFrameStyle.transformOrigin }
            : { scale: mirrorNative ? '-1 1' : undefined }) }
      : activeSpec.name === 'idle' ? idleFrameStyle :
      activeSheet !== null && !sheetLoader.isReady(activeSheet)
        ? idleFrameStyle
        : activeFrameStyle;
    const idleBlink = dockState === 'Off' && displayMotion === 'idle' && poseName === 'idle';
    const heldBlink = activeSpec.kind === 'animation' && !playingNative
      && activeSheet && sheetLoader.isReady(activeSheet) && frame === activeSpec.frames - 1
      && (isDocked || (activeSpec.name === 'lean' && leanHoldToken === sequenceTokenRef.current));
    // Keep the spec stable across steps so the independent blink timer survives frame changes.
    const walkBlink = !pressed && activeSpec.kind === 'animation' && activeSpec.name === 'walk'
      && !playingNative && activeSheet && sheetLoader.isReady(activeSheet) ? activeSpec.blink : null;
    const blinkSpec = walkBlink ?? (!pressed && !restingOnDesktop && (idleBlink || heldBlink)
      ? poseBlinkSpec(characterId, activeSpec.name, walkDirection)
      : null);
    const blinkAsset = walkBlink ? `/chibi/${characterId}-walk-blink.webp`
      : blinkSpec ? poseBlinkArtwork(characterId) : null;
    const blinkArtwork = blinkAsset ? characterAssetSource(blinkAsset) : null;
    const lifeBias = directorRef.current?.bias(Date.now());
    const lifeTempoValue = lifeTempo({
      energy: typeof moodEnergy === 'number' ? moodEnergy / 100 : undefined,
      warm: lifeBias?.warm === true,
      sullen: lifeBias?.sullen === true,
    });
    useEffect(() => {
      if (!stageRef.current || activeSpec.kind === 'animation' || displayMotion === 'drag') return;
      return sampleRestMotion(stageRef.current);
    }, [activeSpec.kind, displayMotion]);

    const lifeStyle = {
      '--life-breath-sec': `${lifeTempoValue.breathSeconds}s`,
      '--life-sway-sec': `${lifeTempoValue.swaySeconds}s`,
      '--life-phase': `${lifeSeedRef.current?.phaseSeconds ?? 0}s`,
      '--life-sway-x': `${lifeSeedRef.current?.swayXPercent ?? 1.1}`,
    } as CSSProperties;

    return (
      <div
        className={`chibi-pet-canvas chibi-pet-${characterId} chibi-pet-imported${characterVisuals(characterId).cssPoseMotion ? ' chibi-pet-css-pose' : ''}`}
        style={{ clipPath: edgeClip }}
        onWheel={handleWheel}
        aria-label={`${characterId} desktop pet`}
      >
        {physics.error && <span role="status" className="chibi-physics-error" title="Desktop physics unavailable">⚠</span>}
        <div
          ref={stageRef}
          className={`chibi-pet-stage pose-${displayMotion}${activeSpec.kind === 'animation' ? ' has-frame-animation' : ''}${peerSpeaking ? ' is-peer-speaking' : ''}${wallLean !== undefined ? ' is-wall-lean' : ''}${bottomDocked ? ' is-bottom-docked' : ''}${physics.jumping ? ' is-roam-jump' : ''}${pressed ? ' is-pressed' : ''}`}
          style={wallLean === undefined ? undefined : { transform: `translateX(${wallLean}%)` }}
        >
          <div className="chibi-pet-shadow" />
          <div ref={physicsLayerRef} className="chibi-pet-physics-feedback">
          <div ref={tapFeedbackRef} className="chibi-pet-tap-feedback">
            <div className="chibi-pet-life" style={lifeStyle}>
            {/* 默认尺寸校准与逐帧变换分层，底边贴边只调整裁切线的垂直对齐。 */}
            <div
              className="chibi-pet-default-size"
              style={bottomDocked ? bottomDockStyle(characterId) : defaultSizeStyle(characterId)}
            >
            <div
              className="chibi-pet-sprite"
              style={spriteFrameStyle}
              role="button"
              tabIndex={0}
              onMouseEnter={(event) => {
                const bounds = event.currentTarget.getBoundingClientRect();
                const direction = event.clientX < bounds.left + bounds.width / 2 ? 'right' : 'left';
                hoverDodgeDirectionRef.current = direction;
                if (focusExpressionRef.current?.quiet(performance.now())) return;
                const now = Date.now();
                if (moodDissatisfied || tapLedgerRef.current.isAnnoyed(now)) {
                  reactToDissatisfaction(direction);
                  return;
                }
                // 偷看被抓包：正在张望或偷瞄时被鼠标凑近，立刻装作若无其事。
                if (!gameMode && poseNameRef.current === 'look' && presenceModeRef.current === 'online' && dockOff()) {
                  focusExpressionRef.current?.interrupt();
                  applyMotion('smug');
                  return;
                }
                // 开心余韵：凑过来时主动亲近一下（有冷却），而不是毫无反应。
                const bias = directorRef.current?.bias(now);
                if (!bias?.warm) {
                  if (!gameMode && !previewMode && mouseFollowMode !== 'off' && isAtRest() && dockOff()
                    && presenceModeRef.current === 'online' && !waitingForReplyRef.current) {
                    focusExpressionRef.current?.hover(true, performance.now());
                  }
                  return;
                }
                if (now - lastWarmGreetAtRef.current < WARM_GREET_COOLDOWN_MS) return;
                const coordinator = positioningCoordinator;
                if (gameMode || presenceModeRef.current !== 'online' || !dockOff() || !isAtRest()
                  || pressAliveRef.current || waitingForReplyRef.current
                  || coordinator.dragInFlight || coordinator.fullscreenHidden || coordinator.fullscreenInFlight
                  || coordinator.physicsInFlight || coordinator.ambientMoveInFlight
                  || coordinator.smartPositioningInFlight || coordinator.fleeInFlight
                  || coordinator.peerConversationInProgress || sleepPhaseRef.current !== 'idle'
                  || phoneAnimationPhaseRef.current !== 'idle') return;
                focusExpressionRef.current?.interrupt();
                lastWarmGreetAtRef.current = now;
                applyMotion(Math.random() < 0.5 ? 'happy' : 'smug');
              }}
              onMouseDown={(event) => {
                focusExpressionRef.current?.interrupt();
                if (event.button !== 0 || (!previewMode && !event.ctrlKey)) return;
                if (!dockOff() && edgeSettledRef.current) { onModelClick?.(); return; }
                if (event.ctrlKey && (previewMode || event.shiftKey)) {
                  event.preventDefault();
                  scalePressRef.current = true;
                  scalePressPositionRef.current = { x: event.clientX, y: event.clientY };
                  takePendingClick();
                  cancelScaleHold();
                  scaleHoldRef.current = setTimeout(() => {
                    scaleHoldRef.current = null;
                    scaleRef.current = 1;
                    onResetScale?.();
                  }, 500);
                  return;
                }
                // 按下这件事先记下来，再谈它要不要打断当前姿态：逃离问的是「按了多久」，
                // 与这一按落在格位上还是帧序列上无关（见 pressAliveRef 的说明）。
                pressAliveRef.current = true;
                pressStartedAtRef.current = Date.now();
                // 连戳期间先记住按压时长，让尚在加载的生闷气动作也能接上。
                if (fleeingRef.current) return;
                if (presenceModeRef.current === 'rest') { onModelClick?.(); return; }
                if (wakeUp()) {
                  onModelClick?.();
                  return;
                }
                if (leaveCornerPhone()) return;
                const spec = getMotion(poseNameRef.current, characterId);
                // 点击期间保留看手机动作，并继续向调用方报告点击。
                const phoneAnimation = isPhoneAnimation(spec);
                if (spec?.kind === 'animation' && !phoneAnimation) {
                  // 气头上的生气脸不许抹掉：逃离途中桌上唯一会播的就是这张脸，抹掉它
                  // 这次「戳毛了」就只剩一次没有表情的位移了。
                  //
                  // mousedown 早于 click，连点的时候每一下都先把帧序列清回待机，再由
                  // click 从头重播——「等用户停手才开始播」的另一半原因就在这里。
                  // 气头上一共也就 2.5s，这段时间里「按住就打断」的交互让位给「它正在气头上」。
                  if ((spec.name === 'sulk' && Date.now() < nextSulkDodgeAtRef.current)
                    || (spec.name === 'angry' && tapLedgerRef.current.isAnnoyed(Date.now()))) {
                    return;
                  }
                  sequenceTokenRef.current += 1;
                  returnToTone();
                  return;
                }
                // 保留进场的 token，掏出手机的动作才能继续接上循环。
                if (!phoneAnimation) sequenceTokenRef.current += 1;
                pressedRef.current = true;
                setPressed(true);
                onModelClick?.();
              }}
              onMouseUp={(event) => {
                if (event.button !== 0) return;
                lastPressDurationRef.current = pressAliveRef.current ? Date.now() - pressStartedAtRef.current : undefined;
                pressAliveRef.current = false;
                pressedRef.current = false;
                setPressed(false);
              }}
              onMouseMove={(event) => {
                if (!scalePressRef.current) return;
                const start = scalePressPositionRef.current;
                if (Math.hypot(event.clientX - start.x, event.clientY - start.y) > 6) cancelScaleHold();
              }}
              onMouseLeave={() => {
                focusExpressionRef.current?.hover(false, performance.now());
                hoverDodgeDirectionRef.current = null;
                cancelScaleHold();
                lastPressDurationRef.current = undefined;
                pressAliveRef.current = false;
                pressedRef.current = false;
                setPressed(false);
              }}
              onClick={(event) => {
                if (previewMode || event.ctrlKey) handleClick();
              }}
              onDoubleClick={(event) => event.preventDefault()}
              onKeyDown={(event) => {
                if (event.key === 'Enter' || event.key === ' ') {
                  event.preventDefault();
                  if (!event.repeat && (previewMode || event.ctrlKey)) handleClick();
                }
              }}
            >
              {/* 原生动图与图集背景二选一：清单命中的动作交给浏览器按段播放。 */}
              {playingNative && nativeSpec && (
                <img
                  key={`${nativeSpec.path}:${nativeRun}`}
                  ref={nativeSpec.loop ? undefined : restartNativeAnimation}
                  className="chibi-pet-native"
                  src={nativeSpec.path}
                  alt=""
                  draggable={false}
                  aria-hidden="true"
                  style={nativeSpec.pad === 0 ? undefined : {
                    left: `${(-nativeSpec.pad / nativeSpec.cell) * 100}%`,
                    top: `${(-nativeSpec.pad / nativeSpec.cell) * 100}%`,
                    width: `${((nativeSpec.cell + 2 * nativeSpec.pad) / nativeSpec.cell) * 100}%`,
                    height: `${((nativeSpec.cell + 2 * nativeSpec.pad) / nativeSpec.cell) * 100}%`,
                  }}
                />
              )}
              {blinkSpec && blinkArtwork && <PoseBlinkOverlay
                frame={frame}
                spec={blinkSpec}
                artwork={blinkArtwork}
                automatic={!gameMode}
                canBlink={canBlink}
                requestRef={blinkRequestRef}
              />}
            </div>
            </div>
          </div>
          </div>
          </div>
        </div>
      </div>
    );
  },
);

ChibiPetCanvas.displayName = 'ChibiPetCanvas';
