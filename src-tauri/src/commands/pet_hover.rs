use std::time::{Duration, Instant};
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{
        GetMonitorInfoW, GetWindowRgnBox, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    },
    UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect, IsIconic, IsWindowVisible},
};

const HOVER_DELAY: Duration = Duration::from_millis(1_500);

#[derive(Default)]
pub(super) struct Hover {
    since: Option<Instant>,
    ready: bool,
}

impl Hover {
    pub(super) fn phase(&self) -> &'static str {
        match (self.since, self.ready) {
            (None, _) => "idle",
            (Some(_), false) => "hovered",
            (Some(_), true) => "ready",
        }
    }

    pub(super) fn sample(&mut self, inside: bool, now: Instant) -> Option<&'static str> {
        let previous = self.phase();
        if inside {
            let since = *self.since.get_or_insert(now);
            self.ready = now.duration_since(since) >= HOVER_DELAY;
        } else {
            *self = Self::default();
        }
        let phase = self.phase();
        (phase != previous).then_some(phase)
    }
}

pub(super) fn cursor() -> Option<POINT> {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point) }.ok()?;
    Some(point)
}

fn contains(rect: RECT, cursor: POINT) -> bool {
    cursor.x >= rect.left && cursor.x < rect.right && cursor.y >= rect.top && cursor.y < rect.bottom
}

/// 返回命中窗口的完整边界。贴边时只把裁剪后可见的区域算作悬停。
pub(super) fn hovered_window(raw: isize, cursor: POINT) -> Option<RECT> {
    let hwnd = HWND(raw as _);
    let mut rect = RECT::default();
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        GetWindowRect(hwnd, &mut rect).ok()?;
        if !contains(rect, cursor) {
            return None;
        }
        let mut clip = RECT::default();
        if GetWindowRgnBox(hwnd, &mut clip).0 != 0
            && !contains(
                clip,
                POINT {
                    x: cursor.x - rect.left,
                    y: cursor.y - rect.top,
                },
            )
        {
            return None;
        }
    }
    Some(rect)
}

pub(super) fn work_area(cursor: POINT) -> Option<RECT> {
    let monitor = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetMonitorInfoW(monitor, &mut info) }
        .as_bool()
        .then_some(info.rcWork)
}

/// `allow_vertical` 为 false 时只考虑横向落点。
///
/// 重力模式下纵向躲开没有意义：窗口被挪到半空后没有支撑面，物理会立刻把它拉回
/// 原处，用户看到的是「往上躲了一下又掉回来」。横向落点则始终有地面可站。
pub(super) fn destination(
    pet: RECT,
    work: RECT,
    cursor: POINT,
    dock_side: Option<&str>,
    allow_vertical: bool,
) -> Option<(i32, i32)> {
    let width = pet.right - pet.left;
    let height = pet.bottom - pet.top;
    let clamp_x = |x: i32| x.clamp(work.left, (work.right - width).max(work.left));
    let clamp_y = |y: i32| y.clamp(work.top, (work.bottom - height).max(work.top));
    let x = if matches!(dock_side, Some("left" | "right")) {
        pet.left
    } else {
        clamp_x(pet.left)
    };
    let y = if dock_side == Some("bottom") {
        pet.top
    } else {
        clamp_y(pet.top)
    };
    // 贴边时沿边移动，保留窗口的裁剪与停靠状态。
    for gap in [24, 0] {
        let mut candidates = vec![
            (clamp_x(cursor.x - width - gap), y),
            (clamp_x(cursor.x + gap + 1), y),
        ];
        if allow_vertical {
            candidates.push((x, clamp_y(cursor.y - height - gap)));
            candidates.push((x, clamp_y(cursor.y + gap + 1)));
        }
        let target = candidates
            .into_iter()
            .filter(|&(x, y)| {
                (dock_side != Some("bottom") || y == pet.top)
                    && (!matches!(dock_side, Some("left" | "right")) || x == pet.left)
                    && !contains(
                        RECT {
                            left: x - gap,
                            top: y - gap,
                            right: x + width + gap,
                            bottom: y + height + gap,
                        },
                        cursor,
                    )
            })
            .min_by_key(|&(x, y)| {
                let dx = i64::from(x) - i64::from(pet.left);
                let dy = i64::from(y) - i64::from(pet.top);
                dx * dx + dy * dy
            });
        if target.is_some() {
            return target;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaving_or_pressing_ctrl_restarts_the_hover_delay() {
        let mut hover = Hover::default();
        let start = Instant::now();
        assert_eq!(hover.sample(true, start), Some("hovered"));
        assert_eq!(
            hover.sample(true, start + Duration::from_millis(1_499)),
            None
        );
        assert_eq!(hover.sample(false, start + HOVER_DELAY), Some("idle"));
        let again = start + HOVER_DELAY;
        assert_eq!(hover.sample(true, again), Some("hovered"));
        assert_eq!(hover.sample(true, again + HOVER_DELAY), Some("ready"));
        assert_eq!(hover.sample(true, again + HOVER_DELAY * 2), None);
    }

    #[test]
    fn moves_to_the_nearest_clear_position_on_a_negative_coordinate_monitor() {
        let work = RECT {
            left: -1_920,
            top: 0,
            right: 0,
            bottom: 1_040,
        };
        let pet = RECT {
            left: -450,
            top: 400,
            right: -150,
            bottom: 700,
        };
        let pointer = POINT { x: -445, y: 550 };
        assert_eq!(
            destination(pet, work, pointer, None, true),
            Some((-420, 400))
        );
    }

    #[test]
    fn moves_along_the_current_edge_when_docked() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1_920,
            bottom: 1_040,
        };
        let pet = RECT {
            left: -250,
            top: 200,
            right: 50,
            bottom: 500,
        };
        let pointer = POINT { x: 25, y: 205 };
        assert_eq!(
            destination(pet, work, pointer, Some("left"), true),
            Some((-250, 230))
        );
    }

    #[test]
    fn gravity_avoids_sideways_instead_of_hopping_up() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1_920,
            bottom: 1_040,
        };
        let pet = RECT {
            left: 700,
            top: 500,
            right: 1_000,
            bottom: 720,
        };
        // 光标压在胸口偏下：向上挪（406）比横向（526）更近，非重力模式会选向上。
        let pointer = POINT { x: 850, y: 650 };
        assert_eq!(
            destination(pet, work, pointer, None, true),
            Some((700, 406))
        );
        // 重力模式下纵向躲开没有支撑点，只能沿地面横向躲。
        assert_eq!(
            destination(pet, work, pointer, None, false),
            Some((526, 500))
        );
    }

    #[test]
    fn a_full_width_pet_has_no_sideways_escape_under_gravity() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1_000,
            bottom: 800,
        };
        let pet = RECT {
            left: 0,
            top: 300,
            right: 1_000,
            bottom: 520,
        };
        let pointer = POINT { x: 500, y: 400 };
        // 横向没有可挪的空间：宁可不躲，也不挪到半空再被重力拉回来。
        assert_eq!(destination(pet, work, pointer, None, false), None);
    }
}
