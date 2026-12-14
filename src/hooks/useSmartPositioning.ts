// 文本光标优先，其余场景按截图寻找低遮挡位置。

import { useEffect, useRef } from 'react';
import type { RefObject } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import type { ChibiPetCanvasHandle } from '../components/ChibiPetCanvas';
import { positioningCoordinator } from './positioningCoordinator';
import { getCharacterId } from '../characterContext';
import { planSmartMove, walkCycleTravelPx } from '../chibi/walkPlan';
import { runSlide } from '../chibi/slideTrack';
import { caretDestination, petObstructs, protectCaret, type CaretSample, type ScreenRect } from '../chibi/caretAvoidance';
import { CHARACTER_IDS } from '../characters';

const POLL_INTERVAL_BASE_MS = 2_500;
const POLL_INTERVAL_MAX_MS = 20_000;
const POLL_INTERVAL_STEP_MS = 2_500;
const FOREGROUND_DEBOUNCE_MS = 700;
const STARTUP_JITTER_MAX_MS = 1_200;
const MIN_MOVE_DISTANCE = 24;
const CARET_INTERVAL_MS = 400;

interface SafeRegion {
  x: number;
  y: number;
  width: number;
  height: number;
}

interface FindSafePositionResult {
  busy?: boolean;
  unchanged: boolean;
  region: SafeRegion | null;
}

export function useSmartPositioning(
  petRef: RefObject<ChibiPetCanvasHandle | null>,
  modelReady: boolean,
  enabled: boolean,
): void {
  const inFlightRef = useRef(false);
  const modelReadyRef = useRef(modelReady);
  const enabledRef = useRef(enabled);
  const currentIntervalRef = useRef(POLL_INTERVAL_BASE_MS);
  const timerRef = useRef<number | null>(null);
  /**
   * 桌宠窗口上一次检测时的可见性。用于识别「隐藏 → 恢复显示」的边界：
   * 恢复那一刻做一次强制检测，让桌宠尽快重新锚定到纯色位置。
   */
  const wasVisibleRef = useRef(true);
  const focusCheckTimerRef = useRef<number | null>(null);
  const lastForegroundSwitchRef = useRef(0);
  const focusedRef = useRef(false);
  /**
   * 用户是否正在操作桌宠（按住 / 拖动 / 长按）。
   *
   * 与 `focusedRef` 互补：按住桌宠拖动时窗口会获得焦点，但下面这些路径
   * 都可能让「正在操作」早于或晚于焦点状态成立，所以单独计数：
   * - 前端 `mousedown` 命中得比 `onFocusChanged` 早，收尾后到的检查会漏网
   * - 用户按住不动（长按）时没有窗口位移，只有这个标志能拦住避让
   * - 拖动结束后 `mouseup` 的展开早于失焦事件，避免松手瞬间被立刻拽走
   *
   * 首个问题（拖动/长按期间仍自动移动）与第二个问题（移动途中获得焦点
   * 应即刻停住）都由「检查移动意图的每一帧都重读这个标志」来解决。
   */
  const userInteractingRef = useRef(false);
  /** 正在执行的避让滑动会话代号；任何取消条件命中时自增即让循环当帧退出 */
  const moveTokenRef = useRef(0);

  /** 请求中止当前避让滑动（同步生效：滑动的下一帧即退出，不再下发位移） */
  const abortMove = () => {
    moveTokenRef.current++;
  };

  useEffect(() => {
    modelReadyRef.current = modelReady;
  }, [modelReady]);

  useEffect(() => {
    enabledRef.current = enabled;
  }, [enabled]);

  // 用户交互期挂起避让：按下即中止可能正在进行的滑动，
  // 松手后补跑一次检查（此时若已失焦，避让自然恢复）。
  useEffect(() => {
    const begin = () => {
      userInteractingRef.current = true;
      abortMove();
    };
    const end = () => {
      if (!userInteractingRef.current) return;
      userInteractingRef.current = false;
      // 松手后给系统一点时间派发失焦事件，再补跑，避免与焦点抖动打架
      if (focusCheckTimerRef.current !== null) {
        window.clearTimeout(focusCheckTimerRef.current);
      }
      focusCheckTimerRef.current = window.setTimeout(() => {
        focusCheckTimerRef.current = null;
        positioningCoordinator.triggerSmartCheck?.();
      }, 250);
    };
    window.addEventListener('mousedown', begin, true);
    window.addEventListener('mouseup', end, true);
    window.addEventListener('blur', end);
    return () => {
      window.removeEventListener('mousedown', begin, true);
      window.removeEventListener('mouseup', end, true);
      window.removeEventListener('blur', end);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (!enabled) {
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
        timerRef.current = null;
      }
      if (focusCheckTimerRef.current !== null) {
        window.clearTimeout(focusCheckTimerRef.current);
        focusCheckTimerRef.current = null;
      }
      return;
    }
    let cancelled = false;
    let caretTimer: number | undefined;
    let caretProbe: Promise<CaretSample | null> | null = null;
    let screenshotInProgress = false;
    let screenshotDestination: ScreenRect | null = null;
    let caretPending = false;

    const charId = getCharacterId();
    const charOffset = charId ? Math.max(0, CHARACTER_IDS.indexOf(charId)) * 800 : 400;

    const animatePosition = async (
      targetX: number,
      targetY: number,
      startX: number,
      startY: number,
      token: number,
    ) => {
      const plan = planSmartMove(targetX - startX, targetY - startY,
        walkCycleTravelPx(charId, targetX > startX ? 'right' : 'left'), charId);

      /**
       * 是否应立即放弃这次滑动。
       *
       * 除了组件卸载（`cancelled`），还要在**每一帧**重读用户的交互状态与
       * 焦点状态：避让的规划/截图/缓动分散在多个 await 之间，用户完全可能
       * 在滑动进行到一半时按下桌宠或把窗口切到前台——此时必须当帧停住，
       * 否则就出现「我正拖着它，它却还在自己滑」的抢夺。
       */
      const shouldAbort = () =>
        cancelled ||
        positioningCoordinator.gameMode ||
        positioningCoordinator.dragInFlight ||
        positioningCoordinator.physicsEnabled ||
        positioningCoordinator.peerConversationInProgress ||
        token !== moveTokenRef.current ||
        userInteractingRef.current ||
        focusedRef.current;

      const slideToTarget = async (interrupted: () => boolean) => {
        const completed = await runSlide({
          fromX: startX,
          fromY: startY,
          toX: targetX,
          toY: targetY,
          durationMs: plan.durationMs,
          linear: plan.walking,
          apply: (x, y) => invoke('set_window_position', { x, y }),
          shouldAbort: interrupted,
        });
        if (!completed || interrupted()) return false;
        // The setter can queue a native write. Read back the final window position before ending the pose.
        const position = await getCurrentWindow().outerPosition();
        return !interrupted() && position.x === targetX && position.y === targetY;
      };

      if (shouldAbort()) return;
      const pet = petRef.current;
      if (plan.walking) {
        await pet?.walkWhileMoving(plan.direction, plan.frameDelayMs, slideToTarget, shouldAbort);
        return;
      }

      // Near-vertical movement keeps the front-facing hover for the whole slide.
      const stopVerticalMove = targetY !== startY ? await pet?.startVerticalMove() : undefined;
      try {
        if (!shouldAbort()) await slideToTarget(shouldAbort);
      } finally {
        stopVerticalMove?.();
      }
    };

    const canCheck = (force = false) =>
      !cancelled && enabledRef.current && modelReadyRef.current &&
      !focusedRef.current && !userInteractingRef.current && !positioningCoordinator.gameMode &&
      !positioningCoordinator.dragInFlight && !positioningCoordinator.physicsEnabled &&
      !positioningCoordinator.ambientMoveInFlight && !positioningCoordinator.peerConversationInProgress &&
      !positioningCoordinator.fleeInFlight && (force ||
        (!positioningCoordinator.fullscreenInFlight && !positioningCoordinator.fullscreenHidden));

    // 开始一次检测的前提。`smartPositioningInFlight` 不并入 `canCheck`：
    // 检测自身进行中时 `canCheck` 仍要为 true，滑动循环靠它判断是否继续。
    const canStartCheck = (force = false) =>
      !positioningCoordinator.smartPositioningInFlight && canCheck(force);

    const readCaret = () => {
      caretProbe ??= invoke<CaretSample | null>('get_text_avoidance_area')
        .then(sample => sample ? { ...sample, area: protectCaret(sample.area, sample.composition) } : null)
        .catch(() => null)
        .finally(() => { caretProbe = null; });
      return caretProbe;
    };

    const runCheck = async (force = false, caretOnly = false, sampledCaret?: CaretSample) => {
      if (inFlightRef.current || !canStartCheck(force)) return;
      // 桌宠整体不可见（离线藏入托盘、进入公寓被 Rust 隐藏、WebView 冻结失败等）
      // 时，屏幕捕获与纯色分析毫无意义：跳过本次检测，定时截图随之停止。
      // isVisible 是轻量 IPC，隐藏期间把它当作低频心跳即可。
      const win = getCurrentWindow();
      if (!caretOnly) {
        const visible = await win.isVisible().catch(() => true);
        if (inFlightRef.current || cancelled) return;
        if (!visible) {
          currentIntervalRef.current = POLL_INTERVAL_MAX_MS;
          wasVisibleRef.current = false;
          return;
        }
        if (!wasVisibleRef.current) {
          wasVisibleRef.current = true;
          force = true;
        }
      }
      if (!canStartCheck(force)) return;

      inFlightRef.current = true;
      positioningCoordinator.smartPositioningInFlight = true;
      // 本次滑动的会话代号：交互/失焦打断时自增，滑动循环据此当帧退出
      const token = ++moveTokenRef.current;
      const current = () => token === moveTokenRef.current && canCheck(force);
      const moveForCaret = async (sample: CaretSample | null) => {
        if (!sample || !canCheck() || !petObstructs(sample.pet, sample.area)) return false;
        screenshotInProgress = false;
        const target = caretDestination(sample);
        if (target) await animatePosition(target.x, target.y, sample.pet.left, sample.pet.top, token);
        return true;
      };
      try {
        const caret = sampledCaret ?? await readCaret();
        if (!current() || await moveForCaret(caret) || caretOnly || !current()) return;
        const [pos, size] = await Promise.all([win.outerPosition(), win.outerSize()]);
        if (!current()) return;

        screenshotInProgress = true;
        const result = await invoke<FindSafePositionResult>('find_safe_position', {
          petX: pos.x,
          petY: pos.y,
          petW: size.width,
          petH: size.height,
          force,
          avoidArea: caret?.area,
        });
        if (!current()) return;

        // A skipped background capture says nothing about whether pixels changed.
        // Keep the existing cadence and try again; do not count it as static.
        if (result.busy) return;
        if (result.unchanged) {
          currentIntervalRef.current = Math.min(
            currentIntervalRef.current + POLL_INTERVAL_STEP_MS,
            POLL_INTERVAL_MAX_MS,
          );
        } else {
          currentIntervalRef.current = POLL_INTERVAL_BASE_MS;
        }

        const region = result.region;
        if (!region) return;

        const targetX = Math.round(region.x + (region.width - size.width) / 2);
        const targetY = Math.round(region.y + (region.height - size.height) / 2);

        const dx = Math.abs(targetX - pos.x);
        const dy = Math.abs(targetY - pos.y);
        if (dx < MIN_MOVE_DISTANCE && dy < MIN_MOVE_DISTANCE) return;

        const latestCaret = await readCaret();
        if (!current() || await moveForCaret(latestCaret) || !current()) return;
        screenshotDestination = { left: targetX, top: targetY, width: size.width, height: size.height };
        if (latestCaret && petObstructs(screenshotDestination, latestCaret.area)) return;
        await animatePosition(targetX, targetY, pos.x, pos.y, token);
      } catch {
      } finally {
        screenshotInProgress = false;
        screenshotDestination = null;
        inFlightRef.current = false;
        positioningCoordinator.smartPositioningInFlight = false;
        if (caretPending) {
          caretPending = false;
          void runCheck(false, true);
        }
      }
    };

    const scheduleCaretCheck = () => {
      if (cancelled) return;
      // Native visibility is authoritative for transparent WebView windows.
      caretTimer = window.setTimeout(async () => {
        if (canCheck()) {
          const sample = await readCaret();
          if (sample && canCheck()) {
            const obstructed = petObstructs(sample.pet, sample.area);
            if (screenshotInProgress && (obstructed ||
              (screenshotDestination && petObstructs(screenshotDestination, sample.area)))) {
              caretPending ||= obstructed;
              abortMove();
            }
            if (obstructed && !inFlightRef.current) await runCheck(false, true, sample);
          }
        }
        scheduleCaretCheck();
      }, canCheck() ? CARET_INTERVAL_MS : CARET_INTERVAL_MS * 4);
    };

    const scheduleNext = () => {
      if (cancelled) return;
      timerRef.current = window.setTimeout(() => {
        void runCheck(false);
        scheduleNext();
      }, currentIntervalRef.current);
    };

    const handleBlur = () => {
      if (focusCheckTimerRef.current !== null) {
        window.clearTimeout(focusCheckTimerRef.current);
      }
      const now = Date.now();
      if (now - lastForegroundSwitchRef.current < FOREGROUND_DEBOUNCE_MS) return;
      lastForegroundSwitchRef.current = now;
      focusCheckTimerRef.current = window.setTimeout(() => {
        focusCheckTimerRef.current = null;
        void runCheck(true);
      }, 500);
    };

    let unlistenFocus: (() => void) | undefined;
    void (async () => {
      const win = getCurrentWindow();
      const unlisten = await win.onFocusChanged(({ payload: focused }) => {
        if (cancelled) return; // 已卸载则不再处理
        focusedRef.current = focused;
        if (!focused) {
          handleBlur();
        } else {
          if (focusCheckTimerRef.current !== null) {
            window.clearTimeout(focusCheckTimerRef.current);
            focusCheckTimerRef.current = null;
          }
          currentIntervalRef.current = POLL_INTERVAL_BASE_MS;
          // 获得焦点 = 用户正在玩桌宠：立即中止可能正在进行的滑动，
          // 而不是等它把这段缓动播完（那正是「正在移动时获得焦点还在动」）
          abortMove();
        }
      });
      if (cancelled) {
        // 组件在 listen resolve 前已卸载，立即清理刚注册的监听器，避免泄漏
        try {
          void Promise.resolve(unlisten()).catch(() => {});
        } catch {
          /* ignore */
        }
      } else {
        unlistenFocus = unlisten;
      }
    })();

    positioningCoordinator.triggerSmartCheck = () => {
      void runCheck(true);
    };
    // 让逃离能按停正在进行的避让滑动（自增会话代号，滑动的下一帧即退出）
    positioningCoordinator.abortSmartMove = abortMove;

    const startupDelay = charOffset + Math.floor(Math.random() * STARTUP_JITTER_MAX_MS);
    timerRef.current = window.setTimeout(() => {
      void runCheck(true);
      scheduleNext();
    }, startupDelay);
    scheduleCaretCheck();

    return () => {
      cancelled = true;
      // 卸载即作废当前滑动会话
      moveTokenRef.current++;
      if (caretTimer !== undefined) window.clearTimeout(caretTimer);
      if (timerRef.current !== null) {
        window.clearTimeout(timerRef.current);
        timerRef.current = null;
      }
      if (focusCheckTimerRef.current !== null) {
        window.clearTimeout(focusCheckTimerRef.current);
        focusCheckTimerRef.current = null;
      }
      unlistenFocus?.();
      positioningCoordinator.triggerSmartCheck = null;
      positioningCoordinator.abortSmartMove = null;
    };
  }, [enabled]);
}
