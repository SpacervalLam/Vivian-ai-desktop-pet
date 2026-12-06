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

pub(super) fn destination(
    pet: RECT,
    work: RECT,
    cursor: POINT,
    dock_side: Option<&str>,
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
        let candidates = [
            (clamp_x(cursor.x - width - gap), y),
            (clamp_x(cursor.x + gap + 1), y),
            (x, clamp_y(cursor.y - height - gap)),
            (x, clamp_y(cursor.y + gap + 1)),
        ];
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
        assert_eq!(destination(pet, work, pointer, None), Some((-420, 400)));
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
            destination(pet, work, pointer, Some("left")),
            Some((-250, 230))
        );
    }
}
