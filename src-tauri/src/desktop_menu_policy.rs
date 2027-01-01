//! Portable policy for temporary companion silence and chat dismissal.
use std::time::{Duration, Instant};

pub const REENTER_COOLDOWN: Duration = Duration::from_secs(60);
pub const QUIET_NOTICE_SETTLE: Duration = Duration::from_millis(1200);
pub const MENU_SLIDE_DURATION: Duration = Duration::from_millis(220);

/// Physical coordinates work identically on scaled displays and monitors left of zero.
pub fn menu_slide_x(from: i32, to: i32, elapsed: Duration) -> i32 {
    let progress = (elapsed.as_secs_f64() / MENU_SLIDE_DURATION.as_secs_f64()).clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - progress).powi(3);
    (f64::from(from) + (f64::from(to) - f64::from(from)) * eased).round() as i32
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuietSideEffects {
    pub active: bool,
    pub revision: u64,
    pub generate_monologue: bool,
}

#[derive(Default, Clone)]
pub struct QuietTransitions {
    pub active: bool,
    pub revision: u64,
    announced: Option<bool>,
    last_monologue_entered: Option<Instant>,
}

impl QuietTransitions {
    pub fn restored(active: bool) -> Self {
        Self { active, revision: 0, announced: Some(active), last_monologue_entered: None }
    }

    /// Toggling Do Not Disturb always succeeds immediately; rapid clicks never fail with an error.
    /// Returns `true` when the state actually changed.
    pub fn set(&mut self, active: bool) -> bool {
        if self.active == active { return false; }
        self.active = active;
        self.revision += 1;
        true
    }

    /// Claim debounced background side effects (control notice, memory write, and optional
    /// inner monologue) once a transition settles at `revision`.
    ///
    /// - Superseded revisions or round-trips back to the already announced state produce `None`.
    /// - Re-entering quiet mode within `REENTER_COOLDOWN` still records the settled transition
    ///   without repeating the inner-monologue model call.
    pub fn claim_settled(&mut self, revision: u64, now: Instant) -> Option<QuietSideEffects> {
        if self.revision != revision || self.announced == Some(self.active) {
            return None;
        }
        self.announced = Some(self.active);
        let generate_monologue = if self.active {
            let cooled_down = self.last_monologue_entered.is_none_or(|last| {
                now.saturating_duration_since(last) >= REENTER_COOLDOWN
            });
            if cooled_down {
                self.last_monologue_entered = Some(now);
                true
            } else {
                false
            }
        } else {
            false
        };
        Some(QuietSideEffects { active: self.active, revision, generate_monologue })
    }
}

pub fn dismiss_on_outside_click(_origin: &str) -> bool { true }

pub fn menu_panel(action: &str) -> Option<&str> {
    match action { "notes" | "shortcuts" => Some(action), _ => None }
}

/// The last enabled movement mode wins; disabling one never enables the other.
pub fn enforce_movement_exclusion(smart: &mut bool, gravity: &mut bool, changed_key: &str) {
    if *smart && *gravity {
        if changed_key == "window.smart_positioning_enabled" { *gravity = false; }
        else { *smart = false; }
    }
}

/// 桌宠运动模式。两个配置开关（智能避让 / 桌面物理）本就可同时关闭，
/// 因此实际只有三种组合；侧边栏用一个三态按钮表达它们，按 `重力 → 避让 → 静止` 循环。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MovementMode {
    Gravity,
    Avoid,
    Still,
}

impl MovementMode {
    /// 从两个配置位推断当前模式。冲突（同时为真）时以重力为准，
    /// 与 `enforce_movement_exclusion` 对历史脏数据的处理保持一致。
    pub fn from_flags(smart_positioning: bool, desktop_physics: bool) -> Self {
        if desktop_physics { Self::Gravity }
        else if smart_positioning { Self::Avoid }
        else { Self::Still }
    }

    /// 下一次点击后应处于的模式。
    pub fn next(self) -> Self {
        match self {
            Self::Gravity => Self::Avoid,
            Self::Avoid => Self::Still,
            Self::Still => Self::Gravity,
        }
    }

    /// 写回配置的两个开关位；三态之间不会出现「同时为真」。
    pub fn flags(self) -> (bool, bool) {
        match self {
            Self::Gravity => (false, true),
            Self::Avoid => (true, false),
            Self::Still => (false, false),
        }
    }

    /// 稳定的线上标识，供前端三态按钮与日志使用。
    pub fn id(self) -> &'static str {
        match self {
            Self::Gravity => "gravity",
            Self::Avoid => "avoid",
            Self::Still => "still",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn movement_switches_are_exclusive_and_can_both_be_off() {
        for initial in [(false, false), (true, false), (false, true)] {
            for (key, enabled) in [("window.smart_positioning_enabled", true), ("window.smart_positioning_enabled", false),
                ("window.desktop_physics_enabled", true), ("window.desktop_physics_enabled", false)] {
                let (mut smart, mut gravity) = initial;
                if key == "window.smart_positioning_enabled" { smart = enabled; } else { gravity = enabled; }
                enforce_movement_exclusion(&mut smart, &mut gravity, key);
                assert!(!(smart && gravity));
                if key == "window.smart_positioning_enabled" { assert_eq!(smart, enabled); }
                else { assert_eq!(gravity, enabled); }
                if !enabled {
                    if key == "window.smart_positioning_enabled" { assert_eq!(gravity, initial.1); }
                    else { assert_eq!(smart, initial.0); }
                }
            }
        }
        let (mut smart, mut gravity) = (true, true);
        enforce_movement_exclusion(&mut smart, &mut gravity, "window");
        assert_eq!((smart, gravity), (false, true), "legacy conflicts keep gravity");
    }
    #[test]
    fn movement_mode_cycles_gravity_avoid_still_without_ever_enabling_both() {
        // 三种合法组合各自映射到唯一模式，且回写后仍是同一模式（幂等）。
        for (mode, (smart, gravity)) in [
            (MovementMode::Gravity, (false, true)),
            (MovementMode::Avoid, (true, false)),
            (MovementMode::Still, (false, false)),
        ] {
            assert_eq!(MovementMode::from_flags(smart, gravity), mode);
            assert_eq!(mode.flags(), (smart, gravity));
            assert_eq!(MovementMode::from_flags(mode.flags().0, mode.flags().1), mode);
        }
        // 轮换顺序固定为 重力 → 避让 → 静止 → 重力，且永不产生「同时为真」。
        let mut mode = MovementMode::Gravity;
        let mut seen = Vec::new();
        for _ in 0..3 {
            mode = mode.next();
            let (smart, gravity) = mode.flags();
            assert!(!(smart && gravity), "{mode:?} 同时开启了避让与重力");
            seen.push(mode.id());
        }
        assert_eq!(seen, vec!["avoid", "still", "gravity"]);
        assert_eq!(mode, MovementMode::Gravity, "三次点击后回到起点");
        // 历史脏数据（两个都为真）按重力处理，不会卡死在冲突态。
        assert_eq!(MovementMode::from_flags(true, true), MovementMode::Gravity);
        assert_eq!(MovementMode::from_flags(true, true).next(), MovementMode::Avoid);
    }

    #[test]
    fn menu_slides_from_outside_the_right_edge_without_overshooting() {
        for (from, to) in [(1920, 1860), (2560, 2500), (0, -60), (-1920, -1980)] {
            assert_eq!(menu_slide_x(from, to, Duration::ZERO), from);
            let mut previous = from;
            for millis in 1..=220 {
                let x = menu_slide_x(from, to, Duration::from_millis(millis));
                assert!(x <= previous && x >= to);
                previous = x;
            }
            assert_eq!(previous, to);
            assert_eq!(menu_slide_x(from, to, Duration::from_secs(10)), to);
            assert!(menu_slide_x(from, to, Duration::from_millis(110)) < from - (from - to) / 2);
        }
    }
    #[test]
    fn menu_slides_back_out_to_the_right_edge() {
        // 退场是入场的镜像：从屏幕内滑回右边缘外，单调不减、不越过终点。
        for (from, to) in [(1860, 1920), (2500, 2560), (-60, 0)] {
            assert_eq!(menu_slide_x(from, to, Duration::ZERO), from);
            let mut previous = from;
            for millis in 1..=220 {
                let x = menu_slide_x(from, to, Duration::from_millis(millis));
                assert!(x >= previous && x <= to);
                previous = x;
            }
            assert_eq!(previous, to);
            assert_eq!(menu_slide_x(from, to, Duration::from_secs(10)), to);
        }
    }
    #[test]
    fn rapid_toggles_always_succeed_without_repeating_model_calls() {
        let start = Instant::now();
        let mut state = QuietTransitions::restored(false);
        assert!(state.set(true));
        for _ in 0..100 { assert!(!state.set(true)); }
        assert_eq!(state.claim_settled(state.revision, start), Some(QuietSideEffects {
            active: true, revision: 1, generate_monologue: true,
        }));
        assert!(state.set(false));
        assert_eq!(state.claim_settled(state.revision, start + Duration::from_secs(1)), Some(QuietSideEffects {
            active: false, revision: 2, generate_monologue: false,
        }));
        // Rapidly toggling back on within cooldown succeeds immediately but skips model call.
        for n in 2..60 {
            assert!(state.set(true));
            assert!(state.active);
            let on_rev = state.revision;
            assert_eq!(state.claim_settled(on_rev, start + Duration::from_secs(n)), Some(QuietSideEffects {
                active: true, revision: on_rev, generate_monologue: false,
            }));
            assert!(state.set(false));
            assert!(!state.active);
            let off_rev = state.revision;
            assert_eq!(state.claim_settled(off_rev, start + Duration::from_secs(n)), Some(QuietSideEffects {
                active: false, revision: off_rev, generate_monologue: false,
            }));
        }
        assert!(state.set(true));
        let final_on = state.revision;
        assert_eq!(state.claim_settled(final_on, start + REENTER_COOLDOWN), Some(QuietSideEffects {
            active: true, revision: final_on, generate_monologue: true,
        }));
        assert!(state.set(false));
        let final_off = state.revision;
        assert_eq!(state.claim_settled(final_off, start + REENTER_COOLDOWN), Some(QuietSideEffects {
            active: false, revision: final_off, generate_monologue: false,
        }));
    }

    #[test]
    fn unsettled_rapid_round_trip_suppresses_control_notice_and_model_calls() {
        let start = Instant::now();
        let mut state = QuietTransitions::restored(false);
        assert!(state.set(true));
        let rev_on = state.revision;
        assert!(state.set(false));
        let rev_off = state.revision;
        // Superseded entry does nothing; settling back to already-announced `false` does nothing.
        assert_eq!(state.claim_settled(rev_on, start + QUIET_NOTICE_SETTLE), None);
        assert_eq!(state.claim_settled(rev_off, start + QUIET_NOTICE_SETTLE), None);
        // Subsequent genuine entry still gets its monologue because none was consumed.
        assert!(state.set(true));
        let rev_on_again = state.revision;
        assert_eq!(state.claim_settled(rev_on_again, start + Duration::from_secs(2)), Some(QuietSideEffects {
            active: true, revision: rev_on_again, generate_monologue: true,
        }));
    }

    #[test]
    fn restored_quiet_state_does_not_count_as_a_new_transition() {
        let now = Instant::now();
        let mut state = QuietTransitions::restored(true);
        assert!(state.active);
        assert_eq!(state.revision, 0);
        assert!(!state.set(true));
        assert_eq!(state.claim_settled(0, now), None);
        assert!(state.set(false));
        assert_eq!(state.claim_settled(1, now), Some(QuietSideEffects {
            active: false, revision: 1, generate_monologue: false,
        }));
        assert!(state.set(true));
        assert_eq!(state.claim_settled(2, now), Some(QuietSideEffects {
            active: true, revision: 2, generate_monologue: true,
        }));
        assert!(!QuietTransitions::restored(false).active);
    }
    #[test]
    fn every_chat_origin_dismisses_on_outside_click() {
        assert!(dismiss_on_outside_click("menu_tool"));
        for origin in ["chat", "header", "shortcut", "tray", "", "menu"] {
            assert!(dismiss_on_outside_click(origin));
        }
        for action in ["notes", "shortcuts"] { assert_eq!(menu_panel(action), Some(action)); }
        assert_eq!(menu_panel("clipboard"), None);
        for action in ["chat", "office", "dnd", "dialogue", "screen"] { assert_eq!(menu_panel(action), None); }
    }
}
