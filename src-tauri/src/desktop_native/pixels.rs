//! Local pixel-region change detection for canvas / non-UIA controls.
//!
//! Uses a fixed physical-pixel box around the target point and requires a
//! minimum count and 2D spread of changed pixels so blinking text carets
//! (1-2 px wide) never cause false positives.

pub const CHANNEL_THRESHOLD: u8 = 10;
pub const MIN_PIXELS: usize = 16;
pub const MIN_SIDE: u32 = 4;
pub const DEFAULT_RADIUS: i32 = 12;

#[derive(Debug, Clone)]
pub struct FrameRgba {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl FrameRgba {
    #[allow(dead_code)]
    pub fn contains_point(&self, x: i32, y: i32) -> bool {
        x >= 0 && y >= 0 && (x as u32) < self.width && (y as u32) < self.height
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegionBox {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RegionDiff {
    pub changed: bool,
    pub comparable: bool,
    pub changed_pixels: usize,
    pub total_pixels: usize,
    pub bbox: Option<RegionBox>,
}

impl RegionDiff {
    pub fn describe(&self) -> String {
        if !self.comparable {
            return "window dimensions changed; pixels are not comparable".into();
        }
        if self.changed {
            if let Some(b) = self.bbox {
                return format!(
                    "{} pixels changed over {}x{} px",
                    self.changed_pixels,
                    b.x1 - b.x0,
                    b.y1 - b.y0
                );
            }
        }
        if self.changed_pixels > 0 {
            format!("only {} pixels changed", self.changed_pixels)
        } else {
            "no pixel changed".into()
        }
    }
}

/// Fixed-size box around `(x, y)` clamped inside `width x height`.
pub fn box_around(x: i32, y: i32, width: u32, height: u32, radius: i32) -> RegionBox {
    let r = radius.max(1);
    let x0 = (x - r).max(0).min(width as i32) as u32;
    let y0 = (y - r).max(0).min(height as i32) as u32;
    let x1 = (x + r + 1).max(0).min(width as i32) as u32;
    let y1 = (y + r + 1).max(0).min(height as i32) as u32;
    RegionBox { x0, y0, x1, y1 }
}

/// Compare two RGBA frames inside `region` (or the whole frame when `None`).
pub fn compare_region(
    before: &FrameRgba,
    after: &FrameRgba,
    region: Option<RegionBox>,
    channel_threshold: u8,
    min_pixels: usize,
    min_side: u32,
) -> RegionDiff {
    if before.width != after.width
        || before.height != after.height
        || before.rgba.len() != (before.width as usize) * (before.height as usize) * 4
        || after.rgba.len() != before.rgba.len()
    {
        return RegionDiff {
            changed: false,
            comparable: false,
            changed_pixels: 0,
            total_pixels: 0,
            bbox: None,
        };
    }
    let bounds = region.unwrap_or(RegionBox {
        x0: 0,
        y0: 0,
        x1: before.width,
        y1: before.height,
    });
    let x0 = bounds.x0.min(before.width);
    let y0 = bounds.y0.min(before.height);
    let x1 = bounds.x1.min(before.width);
    let y1 = bounds.y1.min(before.height);
    if x1 <= x0 || y1 <= y0 {
        return RegionDiff {
            changed: false,
            comparable: true,
            changed_pixels: 0,
            total_pixels: 0,
            bbox: None,
        };
    }
    let total_pixels = ((x1 - x0) as usize) * ((y1 - y0) as usize);
    let stride = before.width as usize * 4;
    let mut changed_pixels = 0usize;
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    for y in y0..y1 {
        let row_off = y as usize * stride;
        for x in x0..x1 {
            let off = row_off + x as usize * 4;
            let dr = before.rgba[off].abs_diff(after.rgba[off]);
            let dg = before.rgba[off + 1].abs_diff(after.rgba[off + 1]);
            let db = before.rgba[off + 2].abs_diff(after.rgba[off + 2]);
            if dr.max(dg).max(db) > channel_threshold {
                changed_pixels += 1;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    let bbox = (changed_pixels > 0).then_some(RegionBox {
        x0: min_x,
        y0: min_y,
        x1: max_x + 1,
        y1: max_y + 1,
    });
    let spread = bbox.is_some_and(|b| (b.x1 - b.x0) >= min_side && (b.y1 - b.y0) >= min_side);
    RegionDiff {
        changed: changed_pixels >= min_pixels && spread,
        comparable: true,
        changed_pixels,
        total_pixels,
        bbox,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank_frame(w: u32, h: u32, rgb: [u8; 3]) -> FrameRgba {
        let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
        for px in rgba.chunks_exact_mut(4) {
            px[0] = rgb[0];
            px[1] = rgb[1];
            px[2] = rgb[2];
            px[3] = 255;
        }
        FrameRgba { width: w, height: h, rgba }
    }

    fn paint_rect(frame: &mut FrameRgba, x0: u32, y0: u32, w: u32, h: u32, rgb: [u8; 3]) {
        for y in y0..(y0 + h).min(frame.height) {
            for x in x0..(x0 + w).min(frame.width) {
                let off = (y as usize * frame.width as usize + x as usize) * 4;
                frame.rgba[off] = rgb[0];
                frame.rgba[off + 1] = rgb[1];
                frame.rgba[off + 2] = rgb[2];
            }
        }
    }

    #[test]
    fn blinking_caret_is_ignored_while_checkbox_change_is_detected() {
        let before = blank_frame(64, 64, [255, 255, 255]);
        let mut caret = before.clone();
        // 2x16 vertical blinking text caret: 32 pixels changed, but width is only 2 < MIN_SIDE(4).
        paint_rect(&mut caret, 30, 22, 2, 16, [0, 0, 0]);
        let rbox = box_around(31, 31, 64, 64, DEFAULT_RADIUS);
        let caret_diff = compare_region(&before, &caret, Some(rbox), CHANNEL_THRESHOLD, MIN_PIXELS, MIN_SIDE);
        assert!(caret_diff.comparable);
        assert!(!caret_diff.changed, "caret must not trigger change: {caret_diff:?}");

        // 5x5 subtle selection highlight (#e8f0fe vs #ffffff -> delta 23 > 10, 25 px >= 16, 5x5 >= 4).
        let mut selected = before.clone();
        paint_rect(&mut selected, 28, 28, 5, 5, [0xe8, 0xf0, 0xfe]);
        let sel_diff = compare_region(&before, &selected, Some(rbox), CHANNEL_THRESHOLD, MIN_PIXELS, MIN_SIDE);
        assert!(sel_diff.changed, "selection box must trigger change: {sel_diff:?}");
        assert_eq!(sel_diff.changed_pixels, 25);
    }

    #[test]
    fn size_mismatch_is_marked_not_comparable() {
        let a = blank_frame(40, 40, [255, 255, 255]);
        let b = blank_frame(42, 40, [255, 255, 255]);
        let diff = compare_region(&a, &b, None, CHANNEL_THRESHOLD, MIN_PIXELS, MIN_SIDE);
        assert!(!diff.comparable);
        assert!(!diff.changed);
    }
}
