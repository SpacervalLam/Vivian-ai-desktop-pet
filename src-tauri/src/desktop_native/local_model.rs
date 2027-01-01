//! One local GUI-Actor process. Drop a cancelled or timed-out stream rather than
//! reading its previous answer as the result of a new request.
use super::pixels::FrameRgba;
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::Mutex,
};

const REVISION: &str = "8f87b366d004425a9823502553e2097c71116ece";
const PROGRAM: &str = include_str!("gui_actor.py");
const IDLE: Duration = Duration::from_secs(60);
pub(super) const UNAVAILABLE: &str = "Local GUI-Actor unavailable. Install via scripts/install-gui-actor.ps1 or use locate.color or an ordinary observation.";
static WORKER: Mutex<Option<(Child, Instant)>> = Mutex::const_new(None);

fn installation() -> Option<(PathBuf, PathBuf)> {
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Vivian/vision/gui-actor-2b");
    let py = root.join("runtime/Scripts/python.exe");
    let weights = root.join(REVISION);
    (py.is_file()
        && weights.join("model.safetensors").metadata().ok()?.len() == 4_454_990_312
        && [
            "tokenizer.json",
            "config.json",
            "preprocessor_config.json",
            "tokenizer_config.json",
        ]
        .iter()
        .all(|name| weights.join(name).is_file()))
    .then_some((py, weights))
}

pub(super) fn installed() -> bool {
    installation().is_some()
}

fn launch() -> Result<Child, String> {
    let (py, weights) = installation().ok_or(UNAVAILABLE)?;
    let mut cmd = Command::new(py);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    cmd.args(["-I", "-u", "-c", PROGRAM])
        .arg(&weights)
        .current_dir(&weights)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "Could not launch local vision runtime".into())
}

async fn receive(child: &mut Child) -> std::io::Result<Value> {
    let mut line = String::new();
    BufReader::new(child.stdout.as_mut().unwrap().take(2048))
        .read_line(&mut line)
        .await?;
    if !line.ends_with('\n') {
        return Err(std::io::Error::other("model closed"));
    }
    Ok(serde_json::from_str(&line)?)
}

// The caller owns the child until a complete reply. Cancellation at any
// await drops the protocol stream and releases the exclusive slot.
pub(super) struct Session {
    slot: tokio::sync::MutexGuard<'static, Option<(Child, Instant)>>,
    child: Child,
}

pub(super) async fn prepare() -> Result<Session, String> {
    let mut slot = WORKER
        .try_lock()
        .map_err(|_| "Local visual model is busy. Observe again later.")?;
    if let Some((mut child, _)) = slot.take() {
        if matches!(child.try_wait(), Ok(None)) {
            return Ok(Session { slot, child });
        }
    }
    let mut child = launch()?;
    let ready = tokio::time::timeout(Duration::from_secs(60), receive(&mut child))
        .await
        .map_err(|_| "Local visual model did not start within 60 seconds")?
        .map_err(|_| "Local vision process failed to start. Check the isolated runtime.")?;
    if ready["ready"] != true {
        return Err(match ready["reason"].as_str() {
            Some("insufficient_memory") => {
                "Insufficient memory for GUI-Actor. Try a color search or a smaller workload."
                    .into()
            }
            _ => format!(
                "Local GUI-Actor initialization failed ({})",
                ready["kind"].as_str().unwrap_or("unknown")
            ),
        });
    }
    Ok(Session { slot, child })
}

impl Session {
    pub(super) async fn infer(
        self,
        image: &FrameRgba,
        target: &str,
        scope: &str,
    ) -> Result<Value, String> {
        let Self {
            mut slot,
            mut child,
        } = self;
        let answer = tokio::time::timeout(Duration::from_secs(30), async {
            let stdin = child.stdin.as_mut().unwrap();
            let line =
                json!({"width":image.width,"height":image.height,"target":target,"scope":scope})
                    .to_string();
            stdin.write_all(line.as_bytes()).await?;
            stdin.write_all(b"\n").await?;
            stdin.write_all(&image.rgba).await?;
            stdin.flush().await?;
            receive(&mut child).await
        })
        .await
        .map_err(|_| "Local visual inference timed out; no point returned")?
        .map_err(|_| "Local vision process failed during inference.")?;
        if !matches!(
            answer["reason"].as_str(),
            Some("insufficient_memory" | "model_error")
        ) {
            let last = Instant::now();
            *slot = Some((child, last));
            tokio::spawn(async move {
                tokio::time::sleep(IDLE).await;
                let mut slot = WORKER.lock().await;
                if slot.as_ref().is_some_and(|(_, at)| *at == last) {
                    slot.take();
                }
            });
        }
        Ok(answer)
    }
}
#[cfg(test)]
#[tokio::test]
#[ignore = "requires the optional Microsoft GUI-Actor checkpoint and Python environment"]
async fn real_gui_actor_locates_a_drawn_target() {
    let mut frame = FrameRgba {
        width: 960,
        height: 540,
        rgba: [28, 34, 40, 255].repeat(960 * 540),
    };
    for (x0, color) in [
        (60, [236, 72, 82]),
        (380, [40, 108, 255]),
        (700, [60, 220, 80]),
    ] {
        for y in 205..335 {
            for x in x0..x0 + 200 {
                let p = (y * 960 + x) * 4;
                frame.rgba[p..p + 3].copy_from_slice(&color);
            }
        }
    }
    for (target, x0) in [("the blue rectangle", 380), ("the red rectangle", 60)] {
        let a = prepare()
            .await
            .unwrap()
            .infer(&frame, target, "fixture")
            .await
            .unwrap();
        eprintln!("{target} {a}");
        let x = a["x"].as_i64().unwrap();
        let y = a["y"].as_i64().unwrap();
        assert!((x0..x0 + 200).contains(&x) && (205..335).contains(&y));
        assert_eq!(a["passes"], 2);
        assert_eq!(a["reused"], false);
    }
    for (scope, reuse) in [("fixture", true), ("other", false), ("other", true)] {
        let answer = prepare()
            .await
            .unwrap()
            .infer(&frame, "the red rectangle", scope)
            .await
            .unwrap();
        assert_eq!(answer["reused"], reuse);
        assert_eq!(answer["passes"], if reuse { 0 } else { 2 });
    }
    frame.rgba[0] ^= 1;
    let changed = prepare()
        .await
        .unwrap()
        .infer(&frame, "the red rectangle", "other")
        .await
        .unwrap();
    assert_eq!(changed["reused"], false);
    WORKER.lock().await.take();
}
