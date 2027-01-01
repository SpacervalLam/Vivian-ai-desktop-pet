//! Read-only, window-bound visual grounding. No inference on the COM/input thread.
use super::{
    pixels::{self, FrameRgba},
    *,
};
use serde_json::json;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Query {
    target: Option<String>,
    color: Option<String>,
    tolerance: Option<u8>,
    region: Option<[i32; 4]>,
}

impl Query {
    pub(crate) fn parse(value: &Value) -> Result<Self, String> {
        let mut q: Self = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        match (&mut q.target, &q.color) {
            (Some(t), None) if q.tolerance.is_none() => {
                *t = t.trim().to_owned();
                if t.is_empty()
                    || t.chars().count() > 200
                    || t.contains("<|")
                    || t.chars().any(char::is_control)
                {
                    return Err("Use a short plain-text visual target (1-200 characters)".into());
                }
            }
            (None, Some(c))
                if c.len() == 7
                    && c.starts_with('#')
                    && c[1..].bytes().all(|b| b.is_ascii_hexdigit())
                    && q.tolerance.unwrap_or(12) <= 48 => {}
            _ => {
                return Err(
                    "locate requires either target or color=#RRGGBB with optional tolerance 0..48"
                        .into(),
                )
            }
        }
        if q.region
            .is_some_and(|[x, y, w, h]| x < 0 || y < 0 || w < 4 || h < 4)
        {
            return Err("region must be [left,top,width,height] in window pixels".into());
        }
        Ok(q)
    }
}

pub struct Captured {
    pub frame: FrameRgba,
    pub origin: (i32, i32),
}

fn crop(frame: &FrameRgba, x: u32, y: u32, width: u32, height: u32) -> FrameRgba {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for j in y..y + height {
        let offset = ((j * frame.width + x) * 4) as usize;
        rgba.extend_from_slice(&frame.rgba[offset..offset + width as usize * 4]);
    }
    FrameRgba {
        width,
        height,
        rgba,
    }
}

impl Captured {
    fn region(&self, region: Option<[i32; 4]>) -> Result<(i32, i32, u32, u32), String> {
        let (ox, oy) = self.origin;
        let [x, y, w, h] =
            region.unwrap_or([ox, oy, self.frame.width as i32, self.frame.height as i32]);
        let (left, top) = (i64::from(x) - i64::from(ox), i64::from(y) - i64::from(oy));
        if left < 0
            || top < 0
            || w < 4
            || h < 4
            || left + i64::from(w) > i64::from(self.frame.width)
            || top + i64::from(h) > i64::from(self.frame.height)
        {
            return Err(format!(
                "region outside captured content (origin {ox},{oy}, size {}x{})",
                self.frame.width, self.frame.height
            ));
        }
        Ok((left as i32, top as i32, w as u32, h as u32))
    }
}

/// Kept only in the session's short-lived snapshot, never in model output.
#[derive(Clone)]
pub struct Anchor {
    pub point: (i32, i32),
    origin: (i32, i32),
    size: (u32, u32),
    at: (u32, u32),
    patch: FrameRgba,
}

impl Anchor {
    pub(crate) fn new(source: &Captured, x: i32, y: i32) -> Result<Self, String> {
        let f = &source.frame;
        if !f.contains_point(x, y) {
            return Err("Candidate outside capture".into());
        }
        let b = pixels::box_around(x, y, f.width, f.height, 24);
        let patch = crop(f, b.x0, b.y0, b.x1 - b.x0, b.y1 - b.y0);
        let base = &patch.rgba[..3];
        if patch
            .rgba
            .chunks_exact(4)
            .all(|p| (0..3).all(|i| p[i].abs_diff(base[i]) < 10))
        {
            // Larger buttons can be flat at the center. Include their boundary.
            let b = pixels::box_around(x, y, f.width, f.height, 80);
            let wider = crop(f, b.x0, b.y0, b.x1 - b.x0, b.y1 - b.y0);
            if wider
                .rgba
                .chunks_exact(4)
                .all(|p| (0..3).all(|i| p[i].abs_diff(base[i]) < 10))
            {
                return Err(
                    "No local visual detail around the candidate; inspect the window".into(),
                );
            }
            return Ok(Self {
                point: (x + source.origin.0, y + source.origin.1),
                origin: source.origin,
                size: (f.width, f.height),
                at: (b.x0, b.y0),
                patch: wider,
            });
        }
        Ok(Self {
            point: (x + source.origin.0, y + source.origin.1),
            origin: source.origin,
            size: (f.width, f.height),
            at: (b.x0, b.y0),
            patch,
        })
    }

    pub(super) fn region(&self) -> pixels::RegionBox {
        pixels::RegionBox {
            x0: self.at.0,
            y0: self.at.1,
            x1: self.at.0 + self.patch.width,
            y1: self.at.1 + self.patch.height,
        }
    }
    #[cfg(test)]
    fn matches(&self, frame: &FrameRgba, origin: (i32, i32)) -> bool {
        if self.size != (frame.width, frame.height) {
            return false;
        }
        let current = crop(
            frame,
            self.at.0,
            self.at.1,
            self.patch.width,
            self.patch.height,
        );
        self.matches_patch(&current, origin, self.size)
    }

    pub(super) fn matches_patch(
        &self,
        current: &FrameRgba,
        origin: (i32, i32),
        size: (u32, u32),
    ) -> bool {
        if self.origin != origin || self.size != size {
            return false;
        }
        let center = pixels::box_around(
            self.point.0 - origin.0 - self.at.0 as i32,
            self.point.1 - origin.1 - self.at.1 as i32,
            current.width,
            current.height,
            6,
        );
        let core = pixels::compare_region(&self.patch, current, Some(center), 22, 10, 2);
        let whole = pixels::compare_region(&self.patch, current, None, 22, 24, 3);
        core.comparable
            && !core.changed
            && whole.comparable
            && whole.changed_pixels * 100 <= whole.total_pixels * 6
    }

    pub(super) fn accepts(&self, a: &Action) -> bool {
        (matches!(a.action.as_str(), "click" | "move" | "guide") || a.canvas_key().is_some())
            && a.element_index.is_none()
            && !a.absolute_coordinates
            && (!a.background || a.canvas_action())
            && a.button.as_deref().unwrap_or("left") == "left"
            && a.x.zip(a.y) == Some(self.point)
    }
}

// Solid, distinct HUD targets only. Do not silently pick the first of two matches.
fn color_point(frame: &FrameRgba, rgb: [u8; 3], tolerance: u8) -> Result<(i32, i32), &'static str> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let mut mask: Vec<bool> = frame
        .rgba
        .chunks_exact(4)
        .map(|p| (0..3).all(|i| p[i].abs_diff(rgb[i]) <= tolerance))
        .collect();
    let mut point = None;
    let mut todo = Vec::new();
    for start in 0..mask.len() {
        if !mask[start] {
            continue;
        }
        mask[start] = false;
        todo.push(start);
        let (mut l, mut r, mut t, mut b, mut n) = (w, 0, h, 0, 0);
        while let Some(index) = todo.pop() {
            let (x, y) = (index % w, index / w);
            n += 1;
            if n > 500_000 {
                return Err("too_broad");
            }
            l = l.min(x);
            r = r.max(x);
            t = t.min(y);
            b = b.max(y);
            for next in [
                (x > 0).then(|| index - 1),
                (x + 1 < w).then_some(index + 1),
                (y > 0).then(|| index - w),
                (y + 1 < h).then_some(index + w),
            ]
            .into_iter()
            .flatten()
            {
                if mask[next] {
                    mask[next] = false;
                    todo.push(next);
                }
            }
        }
        if n < 25 || r - l < 4 || b - t < 4 || n * 10 < (r - l + 1) * (b - t + 1) * 6 {
            continue;
        }
        if l == 0 || t == 0 || r + 1 == w || b + 1 == h || n * 2 > w * h {
            return Err("clipped_or_background");
        }
        let (x, y) = ((l + r) / 2, (t + b) / 2);
        let mid = 4 * (y * w + x);
        if !(0..3).all(|i| frame.rgba[mid + i].abs_diff(rgb[i]) <= tolerance) {
            continue;
        }
        if point.replace((x as i32, y as i32)).is_some() {
            return Err("multiple_color_targets");
        }
    }
    point.ok_or("no_color_target")
}

pub(crate) async fn locate(
    owner: String,
    window: WindowTarget,
    query: Query,
    cfg: DesktopConfig,
) -> Result<Reply, String> {
    let started = Instant::now();
    let model = if query.target.is_some() {
        Some(super::local_model::prepare().await?)
    } else {
        None
    };
    let ready = Instant::now();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let snapshot = request(
        owner.clone(),
        Request::VisualFrame { window, tx },
        cfg.clone(),
    )
    .await?;
    let frame = rx.await.map_err(|_| "Window capture was cancelled")?;
    let captured = Instant::now();
    let id = snapshot.data["screenshot_id"]
        .as_str()
        .ok_or("Missing visual snapshot")?
        .to_owned();
    let (left, top, w, h) = frame.region(query.region)?;
    let mode = if query.target.is_some() {
        "gui_actor_2b"
    } else {
        "color"
    };
    let mut result = json!({"window":window,"found":false,"method":mode,"untrusted":true,
        "coordinate_space":"window_physical_pixels","image_origin_in_window":{"x":frame.origin.0,"y":frame.origin.1},
        "capture_size":[frame.frame.width,frame.frame.height],
        "next_step":"No reliable target. Narrow the region or observe the window; do not guess coordinates."});
    let candidate = if let (Some(target), Some(model)) = (query.target, model) {
        if w.min(h) < 28 || w.max(h) > w.min(h).saturating_mul(12) {
            return Err("For visual descriptions use a region at least 28px on each side, aspect ratio <=12".into());
        }
        let view = query
            .region
            .map(|_| crop(&frame.frame, left as u32, top as u32, w, h));
        use sha2::{Digest, Sha256};
        let scope = serde_json::to_vec(&(
            &owner,
            window,
            query.region,
            frame.origin,
            frame.frame.width,
            frame.frame.height,
        ))
        .map_err(|e| e.to_string())?;
        let scope = format!("{:x}", Sha256::digest(scope));
        let answer = model
            .infer(view.as_ref().unwrap_or(&frame.frame), &target, &scope)
            .await?;
        for key in ["model_ms", "score", "device", "passes", "kind", "reused"] {
            if let Some(value) = answer.get(key) {
                result[key] = value.clone();
            }
        }
        if let Some(reason) = answer["reason"].as_str() {
            Err(reason.to_string())
        } else {
            let x = answer["x"].as_u64().filter(|&v| v < w as u64);
            let y = answer["y"].as_u64().filter(|&v| v < h as u64);
            if !answer["score"]
                .as_f64()
                .is_some_and(|v| (0.70..=1.).contains(&v))
            {
                Err("weak_or_invalid_score".into())
            } else {
                x.zip(y)
                    .map(|(x, y)| (x as i32, y as i32))
                    .ok_or("invalid_model_point".to_string())
            }
        }
    } else {
        let view = crop(&frame.frame, left as u32, top as u32, w, h);
        let color = query.color.unwrap();
        let rgb = u32::from_str_radix(&color[1..], 16)
            .map_err(|_| "Invalid RGB")?
            .to_be_bytes();
        tokio::task::spawn_blocking(move || {
            color_point(
                &view,
                [rgb[1], rgb[2], rgb[3]],
                query.tolerance.unwrap_or(12),
            )
        })
        .await
        .map_err(|_| "Color search failed")?
        .map_err(str::to_owned)
    };
    let localized = Instant::now();
    match candidate.and_then(|(x, y)| Anchor::new(&frame, left + x, top + y)) {
        Ok(anchor) => {
            let (x, y) = anchor.point;
            drop(frame);
            request(
                owner,
                Request::BindVisual {
                    window,
                    id: id.clone(),
                    anchor,
                },
                cfg,
            )
            .await?;
            result["found"] = json!(true);
            result["screenshot_id"] = json!(id);
            result["x"] = json!(x);
            result["y"] = json!(y);
            result["next_step"] = if guide_mode() {
                json!("Candidate only. Use guide with this window, screenshot_id and unmodified x,y. Never send input.")
            } else {
                json!("Candidate only. Use this window, screenshot_id and exact x,y for one background=true computer_action click or single key (arrow/WASD/space) on a compatible inactive canvas, or move for a visual pointer only. No offset, automatic repeat or foreground fallback.")
            };
        }
        Err(reason) => result["reason"] = json!(reason),
    }
    let done = Instant::now();
    result["timing_ms"] = json!({
        "prepare": (ready-started).as_millis(),
        "capture": (captured-ready).as_millis(),
        "search": (localized-captured).as_millis(),
        "bind": (done-localized).as_millis(),
        "after_capture": (done-captured).as_millis(),
        "total": (done-started).as_millis()
    });
    Ok(Reply {
        data: result,
        images: vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn blank() -> Captured {
        Captured {
            origin: (8, 4),
            frame: FrameRgba {
                width: 140,
                height: 100,
                rgba: vec![0; 140 * 100 * 4],
            },
        }
    }
    fn block(f: &mut FrameRgba, left: usize) {
        for y in 30..50 {
            for x in left..left + 30 {
                let p = (y * f.width as usize + x) * 4;
                f.rgba[p..p + 4].copy_from_slice(&[210, 40, 90, 255]);
            }
        }
    }
    #[test]
    fn query_rejects_mixed_modes_bad_geometry_and_special_tokens() {
        for q in [
            json!({}),
            json!({"target":" "}),
            json!({"target":"<|image_pad|>"}),
            json!({"target":"go","color":"#123456"}),
            json!({"target":"ok","tolerance":2}),
            json!({"color":"#ffffff","tolerance":49}),
            json!({"color":"#zz1100"}),
            json!({"target":"go","region":[-1,0,30,40]}),
            json!({"target":"go","click":true}),
        ] {
            assert!(Query::parse(&q).is_err(), "{q}");
        }
        assert!(Query::parse(&json!({"target":"开始游戏"})).is_ok());
        let src = blank();
        assert!(src.region(Some([0, 0, 8, 8])).is_err());
        assert!(src.region(Some([i32::MAX, 4, i32::MAX, 8])).is_err());
        assert_eq!(
            src.region(Some([28, 14, 30, 30])).unwrap(),
            (20, 10, 30, 30)
        );
    }
    #[test]
    fn solid_target_needs_a_unique_unclipped_match() {
        let mut src = blank();
        let find = |f: &FrameRgba| color_point(f, [208, 40, 90], 2);
        assert_eq!(find(&src.frame), Err("no_color_target"));
        block(&mut src.frame, 20);
        assert_eq!(find(&src.frame), Ok((34, 39)));
        block(&mut src.frame, 80);
        assert_eq!(find(&src.frame), Err("multiple_color_targets"));
        assert_eq!(find(&crop(&src.frame, 72, 20, 60, 45)), Ok((22, 19)));
        assert_eq!(
            find(&crop(&src.frame, 85, 20, 50, 45)),
            Err("clipped_or_background")
        );
    }
    #[test]
    fn binding_detects_changed_pixels_and_prevents_retargeting() {
        let mut src = blank();
        assert!(Anchor::new(&src, 34, 39).is_err());
        block(&mut src.frame, 20);
        let anchor = Anchor::new(&src, 34, 39).unwrap();
        assert_eq!(anchor.point, (42, 43));
        assert!(anchor.matches(&src.frame, src.origin));
        assert!(!anchor.matches(&src.frame, (9, 4)));
        assert!(!anchor.matches(&crop(&src.frame, 0, 0, 125, 100), src.origin));
        block(&mut src.frame, 85);
        assert!(anchor.matches(&src.frame, src.origin));
        src.frame.rgba.fill(0);
        assert!(!anchor.matches(&src.frame, src.origin));
        let a = Action {
            action: "click".into(),
            x: Some(42),
            y: Some(43),
            ..Default::default()
        };
        assert!(anchor.accepts(&a));
        assert!(!anchor.accepts(&Action {
            x: Some(43),
            ..a.clone()
        }));
        assert!(!anchor.accepts(&Action {
            action: "drag".into(),
            ..a.clone()
        }));
        assert!(!anchor.accepts(&Action {
            background: true,
            ..a.clone()
        }));
        assert!(!anchor.accepts(&Action {
            button: Some("right".into()),
            ..a
        }));
    }
}
