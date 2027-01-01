use super::*;
use base64::Engine;
use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hasher};

struct Frame {
    session: String,
    tab: String,
    generation: u64,
    token: String,
    created: Instant,
    viewport: Value,
    pixels: Tiles,
}
static FRAMES: std::sync::Mutex<VecDeque<Frame>> = std::sync::Mutex::new(VecDeque::new());

pub(super) async fn viewport(
    app: &tauri::AppHandle,
    op: &Operation,
    id: &str,
) -> Result<Value, String> {
    let metrics = cdp(app, op, id, "Page.getLayoutMetrics", json!({})).await?;
    let v = &metrics["cssVisualViewport"];
    if !["clientWidth", "clientHeight"]
        .iter()
        .all(|k| v[*k].as_f64().is_some_and(|n| n > 0.0))
        || v["scale"].as_f64() != Some(1.0)
    {
        return Err("Cannot map viewport; reset pinch zoom and capture again".into());
    }
    Ok(v.clone())
}

// Keep only small tile fingerprints. Animations elsewhere need not block input.
struct Tiles {
    w: usize,
    h: usize,
    hashes: Vec<u64>,
}
const SIDE: usize = 32;
impl Tiles {
    fn read(data: &str) -> Result<Self, String> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| e.to_string())?;
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .map_err(|e| e.to_string())?;
        let size = reader
            .output_buffer_size()
            .filter(|s| *s <= 64 * 1024 * 1024)
            .ok_or("Viewport too large")?;
        let mut buf = vec![0; size];
        let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
        let (w, h) = (info.width as usize, info.height as usize);
        if !matches!(info.color_type, png::ColorType::Rgb | png::ColorType::Rgba) {
            return Err("Unsupported screenshot format".into());
        }
        let stride = info.line_size;
        let bpp = stride / w;
        let mut hashes = Vec::new();
        for y in (0..h).step_by(SIDE) {
            for x in (0..w).step_by(SIDE) {
                let mut hash = DefaultHasher::new();
                for row in y..h.min(y + SIDE) {
                    hash.write(&buf[row * stride + x * bpp..row * stride + w.min(x + SIDE) * bpp]);
                }
                hashes.push(hash.finish());
            }
        }
        Ok(Self { w, h, hashes })
    }
}

pub(super) fn remember(
    session: &str,
    id: &str,
    generation: u64,
    viewport: Value,
    data: &str,
) -> Result<String, String> {
    let pixels = Tiles::read(data)?;
    let token = uuid::Uuid::new_v4().to_string();
    let result=json!({"tab_id":id,"frame_id":token,"width":pixels.w,"height":pixels.h,"coordinate_space":"original_png_pixels_top_left","expires_in_seconds":120,"image_png_base64":data,"untrusted":true}).to_string();
    let mut frames = FRAMES.lock().map_err(|_| "Frame cache unavailable")?;
    frames.retain(|f| f.session != session && f.created.elapsed().as_secs() < 120);
    if frames.len() >= 16 {
        frames.pop_front();
    }
    frames.push_back(Frame {
        session: session.into(),
        tab: id.into(),
        generation,
        token,
        created: Instant::now(),
        viewport,
        pixels,
    });
    Ok(result)
}

type Point = (f64, f64);
pub(super) struct Gesture {
    start: Point,
    end: Option<Point>,
    hover: bool,
    generation: u64,
}
const STALE: &str =
    "Screenshot expired or target changed. Inspect a fresh browser screenshot before acting.";
async fn check_generation(
    app: &tauri::AppHandle,
    op: &Operation,
    id: &str,
    generation: u64,
) -> Result<(), String> {
    let key = id.to_string();
    main(app, op, move |h| {
        if h.borrow()
            .tabs
            .get(&key)
            .is_none_or(|t| t.generation != generation)
        {
            return Err(STALE.into());
        }
        Ok(())
    })
    .await
}
pub(super) async fn prepare(
    app: &tauri::AppHandle,
    op: &Operation,
    id: &str,
    session: &str,
    generation: u64,
    args: &Value,
) -> Result<Gesture, String> {
    let frame = {
        let mut frames = FRAMES.lock().map_err(|_| "Frame cache unavailable")?;
        let i = frames
            .iter()
            .position(|f| {
                f.session == session
                    && f.tab == id
                    && args["tab_id"] == id
                    && args["frame_id"] == f.token
            })
            .ok_or(STALE)?;
        frames.remove(i).ok_or(STALE)?
    };
    if frame.generation != generation || frame.created.elapsed().as_secs() >= 120 {
        return Err(STALE.into());
    }
    let image = cdp(
        app,
        op,
        id,
        "Page.captureScreenshot",
        json!({"format":"png","fromSurface":true,"captureBeyondViewport":false}),
    )
    .await?;
    let now = Tiles::read(image["data"].as_str().ok_or(STALE)?)?;
    let v = viewport(app, op, id).await?;
    if v != frame.viewport || (now.w, now.h) != (frame.pixels.w, frame.pixels.h) {
        return Err(STALE.into());
    }
    let point = |a: &str, b: &str| -> Result<Point, String> {
        let coord = |k: &str, max: usize| {
            args[k]
                .as_u64()
                .filter(|n| *n < max as u64)
                .map(|n| n as usize)
                .ok_or("Point outside screenshot")
        };
        let (x, y) = (coord(a, now.w)?, coord(b, now.h)?);
        let i = y / SIDE * now.w.div_ceil(SIDE) + x / SIDE;
        if now.hashes[i] != frame.pixels.hashes[i] {
            return Err(STALE.into());
        }
        Ok((
            (x as f64 + 0.5) * v["clientWidth"].as_f64().ok_or(STALE)? / now.w as f64,
            (y as f64 + 0.5) * v["clientHeight"].as_f64().ok_or(STALE)? / now.h as f64,
        ))
    };
    let start = point("x", "y")?;
    let end = match args["action"].as_str() {
        Some("drag") => Some(point("end_x", "end_y")?),
        Some("click" | "hover") => None,
        _ => return Err("Invalid visual action".into()),
    };
    check_generation(app, op, id, generation).await?;
    Ok(Gesture {
        start,
        end,
        hover: args["action"] == "hover",
        generation,
    })
}
impl Gesture {
    pub(super) async fn send(
        self,
        app: &tauri::AppHandle,
        op: &Operation,
        id: &str,
    ) -> Result<(), String> {
        let method = "Input.dispatchMouseEvent";
        let (x, y) = self.start;
        if self.hover {
            cdp(
                app,
                op,
                id,
                method,
                json!({"type":"mouseMoved","x":x,"y":y}),
            )
            .await?;
            return Ok(());
        }
        let down =
            json!({"type":"mousePressed","x":x,"y":y,"button":"left","buttons":1,"clickCount":1});
        let up = |x: f64, y: f64| json!({"type":"mouseReleased","x":x,"y":y,"button":"left","buttons":0,"clickCount":1});
        let Some((ex, ey)) = self.end else {
            return input_pair(app, op, id, method, down, up(x, y)).await;
        };
        let mut release = InputRelease {
            app: app.clone(),
            id: id.into(),
            method,
            event: Some(up(x, y)),
        };
        cdp(app, op, id, method, down).await?;
        for step in 1..=16 {
            tokio::time::sleep(Duration::from_millis(12)).await;
            check_generation(app, op, id, self.generation).await?;
            let t = step as f64 / 16.0;
            let (px, py) = (x + (ex - x) * t, y + (ey - y) * t);
            release.event = Some(up(px, py));
            cdp(
                app,
                op,
                id,
                method,
                json!({"type":"mouseMoved","x":px,"y":py,"button":"left","buttons":1}),
            )
            .await?;
        }
        cdp(app, op, id, method, up(ex, ey)).await?;
        release.event = None;
        Ok(())
    }
}
