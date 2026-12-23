#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod catalog;
mod payload;
#[cfg(windows)]
mod speech_trust;

use catalog::{
    download_character_pack, fetch_github_characters, fetch_remote_character_icon,
    inspect_local_character_zips, is_valid_character_id, scan_nearby_local_characters,
    stage_starter_characters,
};
use payload::{
    archive_matches, available_bytes, current_exe_dir, default_install_dir, extract_nsis_payload,
    file_len, find_nearby_file, format_nsis_external_starters_args, read_embedded_payload,
    run_nsis_command_cancellable, try_run_silent_passthrough, EmbeddedPayload, InstallerMetadata,
    NsisRun,
};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Icon, Window, WindowBuilder};
use wry::http::{header::CONTENT_TYPE, Response, StatusCode};
use wry::{DragDropEvent, WebViewBuilder};

const INDEX_HTML: &str = include_str!("../ui/index.html");
const APP_ICON_PNG: &[u8] = include_bytes!("../../icons/128x128.png");

/// Minimum free bytes kept aside so a nearly full volume fails before NSIS starts.
const INSTALL_SPACE_MARGIN: u64 = 32 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Lang {
    Zh,
    En,
    Ja,
}

impl Lang {
    fn parse(tag: &str) -> Self {
        let lower = tag.to_ascii_lowercase();
        if lower.starts_with("en") {
            Lang::En
        } else if lower.starts_with("ja") {
            Lang::Ja
        } else {
            Lang::Zh
        }
    }

    fn pick<'a>(self, zh: &'a str, en: &'a str, ja: &'a str) -> &'a str {
        match self {
            Lang::Zh => zh,
            Lang::En => en,
            Lang::Ja => ja,
        }
    }

    fn window_title(self, version: &str) -> String {
        match self {
            Lang::Zh => format!("Vivian {version} 安装程序"),
            Lang::En => format!("Vivian {version} Setup"),
            Lang::Ja => format!("Vivian {version} インストーラー"),
        }
    }
}

#[derive(Debug)]
enum UserEvent {
    Ipc(String),
    EvalJs { script: String, install_finished: bool },
    ShowWindow,
    DragHover(bool),
    FilesDropped(Vec<PathBuf>),
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum ClientCommand {
    Ready {
        #[serde(default)]
        language: Option<String>,
    },
    SetLanguage {
        language: String,
    },
    Drag,
    Minimize,
    Close,
    CancelInstall,
    ScanGithubCharacters,
    BrowseLocalCharacters,
    BrowseResource {
        id: String,
    },
    BrowseInstallDir {
        current: String,
    },
    StartInstall {
        #[serde(default)]
        approve_speech: bool,
        install_dir: String,
        characters: Vec<SelectedCharacter>,
        resources: Vec<SelectedItem>,
    },
    OpenInstallDir {
        install_dir: String,
    },
    OpenGithubReleases,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct SelectedCharacter {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    download_url: Option<String>,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    size_bytes: u64,
    #[serde(default)]
    sha256: Option<String>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct SelectedItem {
    id: String,
    path: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct InitialResourceState {
    id: String,
    label: String,
    description: String,
    filename: String,
    path: Option<String>,
    checked: bool,
    size_bytes: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct InitPayload {
    speech_approval_needed: bool,
    version: String,
    product_name: String,
    github_repo: String,
    install_dir: String,
    exe_dir: String,
    preview_mode: bool,
    rounded_frame: bool,
    payload_bytes: u64,
    free_bytes: Option<u64>,
    existing_install: bool,
    resources: Vec<InitialResourceState>,
}

fn send_event(proxy: &EventLoopProxy<UserEvent>, event_type: &str, data: serde_json::Value) {
    let envelope = serde_json::json!({ "type": event_type, "data": data });
    if let Ok(json) = serde_json::to_string(&envelope) {
        let js = format!("window.__onInstallerEvent && window.__onInstallerEvent({json});");
        let _ = proxy.send_event(UserEvent::EvalJs {
            script: js,
            install_finished: matches!(
                event_type,
                "installComplete" | "installError" | "installCanceled"
            ),
        });
    }
}

/// Errors travel as a locale-independent key plus optional raw detail.
fn send_error(
    proxy: &EventLoopProxy<UserEvent>,
    key: &str,
    params: serde_json::Value,
    detail: Option<String>,
    install_dir: &str,
) {
    let (free_bytes, existing_install) = dir_state(install_dir);
    send_event(
        proxy,
        "installError",
        serde_json::json!({
            "key": key,
            "params": params,
            "detail": detail,
            "freeBytes": free_bytes,
            "existingInstall": existing_install,
        }),
    );
}

fn send_canceled(proxy: &EventLoopProxy<UserEvent>, install_dir: &str) {
    let (free_bytes, existing_install) = dir_state(install_dir);
    send_event(
        proxy,
        "installCanceled",
        serde_json::json!({
            "freeBytes": free_bytes,
            "existingInstall": existing_install,
        }),
    );
}

fn send_progress(
    proxy: &EventLoopProxy<UserEvent>,
    percent: Option<u32>,
    stage: &str,
    indeterminate: bool,
    stage_detail: Option<&str>,
) {
    send_event(
        proxy,
        "installProgress",
        serde_json::json!({
            "percent": percent,
            "stage": stage,
            "indeterminate": indeterminate,
            "stageDetail": stage_detail,
        }),
    );
}

fn dir_state(dir: &str) -> (Option<u64>, bool) {
    let path = Path::new(dir);
    (available_bytes(path), path.join("vivian.exe").is_file())
}

fn build_init_payload(
    meta: &InstallerMetadata,
    preview_mode: bool,
    rounded_frame: bool,
    payload_bytes: u64,
) -> InitPayload {
    let exe_dir = current_exe_dir();
    let resources = meta
        .resources
        .iter()
        .map(|r| {
            let found = find_nearby_file(&exe_dir, &r.filename);
            InitialResourceState {
                id: r.id.clone(),
                label: r.label.clone(),
                description: r.description.clone(),
                filename: r.filename.clone(),
                checked: found.is_some(),
                size_bytes: found.as_deref().map(file_len).unwrap_or(0),
                path: found,
            }
        })
        .collect();

    let install_dir = default_install_dir();
    let (free_bytes, existing_install) = dir_state(&install_dir);

    InitPayload {
        #[cfg(windows)]
        speech_approval_needed: !preview_mode && speech_trust::needs_approval(),
        #[cfg(not(windows))]
        speech_approval_needed: false,
        version: meta.version.clone(),
        product_name: meta.product_name.clone(),
        github_repo: meta.github_repo.clone(),
        install_dir,
        exe_dir: exe_dir.to_string_lossy().to_string(),
        preview_mode,
        rounded_frame,
        payload_bytes,
        free_bytes,
        existing_install,
        resources,
    }
}

#[cfg(target_os = "windows")]
fn apply_windows_styling(window: &Window) -> bool {
    use tao::platform::windows::WindowExtWindows;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
        DWMWCP_ROUND,
    };

    let hwnd = HWND(window.hwnd() as *mut _);
    unsafe {
        let corner = DWMWCP_ROUND;
        let rounded = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            std::mem::size_of_val(&corner) as u32,
        )
        .is_ok();
        let dark: i32 = 0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const _,
            std::mem::size_of_val(&dark) as u32,
        );
        rounded
    }
}

#[cfg(not(target_os = "windows"))]
fn apply_windows_styling(_window: &Window) -> bool {
    false
}

fn center_window(window: &Window) {
    if let Some(monitor) = window
        .current_monitor()
        .or_else(|| window.primary_monitor())
    {
        let mon_pos = monitor.position();
        let mon_size = monitor.size();
        let win_size = window.outer_size();
        let x = mon_pos.x + ((mon_size.width as i32 - win_size.width as i32) / 2).max(0);
        let y = mon_pos.y + ((mon_size.height as i32 - win_size.height as i32) / 2).max(0);
        window.set_outer_position(PhysicalPosition::new(x, y));
    }
}

fn localized_resource_label<'a>(lang: Lang, id: &str, fallback: &'a str) -> &'a str {
    match id {
        "fonts" => lang.pick("手写字体包", "Handwriting Fonts Pack", "手書きフォントパック"),
        _ => fallback,
    }
}

#[cfg(target_os = "windows")]
fn load_window_icon() -> Option<Icon> {
    use tao::platform::windows::IconExtWindows;
    Icon::from_resource(1, None).ok()
}

#[cfg(not(target_os = "windows"))]
fn load_window_icon() -> Option<Icon> {
    None
}

#[cfg(target_os = "windows")]
fn app_running() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    match std::process::Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq vivian.exe", "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        Ok(out) => String::from_utf8_lossy(&out.stdout)
            .to_ascii_lowercase()
            .contains("vivian.exe"),
        Err(_) => false,
    }
}

/// Ask the installed Tauri windows to close so Vivian can flush pending work
/// and stop its recovery supervisor. Never close a same-name app in another folder.
#[cfg(windows)]
fn request_app_close(executable: &Path) -> bool {
    use std::os::windows::ffi::OsStringExt;
    use windows::{
        core::{BOOL, PWSTR},
        Win32::{
            Foundation::{CloseHandle, HWND, LPARAM, WPARAM},
            System::Threading::{
                OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
            UI::WindowsAndMessaging::{
                EnumWindows, GetClassNameW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
            },
        },
    };
    struct Target {
        exe: PathBuf,
        requested: bool,
    }
    unsafe extern "system" fn visit(window: HWND, param: LPARAM) -> BOOL {
        let mut class = [0; 64];
        let len = GetClassNameW(window, &mut class);
        if len <= 0 || !class[..len as usize].iter().copied().eq("Tauri Window".encode_utf16()) {
            return BOOL(1);
        }
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return BOOL(1);
        };
        let mut path = vec![0; 32768];
        let mut len = path.len() as u32;
        let result = QueryFullProcessImageNameW(
            process, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut len,
        );
        let _ = CloseHandle(process);
        // EnumWindows calls us synchronously while target is alive.
        let target = &mut *(param.0 as *mut Target);
        if result.is_ok() {
            let exe = std::ffi::OsString::from_wide(&path[..len as usize]);
            if fs::canonicalize(exe).ok().as_ref() == Some(&target.exe)
                && PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok()
            {
                target.requested = true;
            }
        }
        BOOL(1)
    }
    let Ok(exe) = fs::canonicalize(executable) else {
        return false;
    };
    let mut target = Target { exe, requested: false };
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM((&mut target as *mut Target) as isize));
    }
    target.requested
}

fn spawn_github_scan(repo: String, proxy: EventLoopProxy<UserEvent>) {
    thread::spawn(move || match fetch_github_characters(&repo) {
        Ok(characters) => {
            send_event(
                &proxy,
                "githubCharacters",
                serde_json::json!({ "ok": true, "characters": characters }),
            );
            for pack in characters {
                let p = proxy.clone();
                thread::spawn(move || {
                    if let Some(avatar_data_url) = fetch_remote_character_icon(&pack) {
                        send_event(
                            &p,
                            "characterAvatarLoaded",
                            serde_json::json!({
                                "id": pack.id,
                                "avatarDataUrl": avatar_data_url,
                            }),
                        );
                    }
                });
            }
        }
        Err(error) => {
            send_event(
                &proxy,
                "githubCharacters",
                serde_json::json!({ "ok": false, "error": error }),
            );
        }
    });
}

fn spawn_local_scan(meta: Arc<InstallerMetadata>, proxy: EventLoopProxy<UserEvent>) {
    thread::spawn(move || {
        let exe_dir = current_exe_dir();
        let resource_filenames: Vec<String> =
            meta.resources.iter().map(|r| r.filename.clone()).collect();
        let characters = scan_nearby_local_characters(&exe_dir, &resource_filenames);
        send_event(
            &proxy,
            "localCharactersScanned",
            serde_json::json!({ "characters": characters }),
        );
    });
}

fn handle_dropped_files(
    paths: Vec<PathBuf>,
    meta: Arc<InstallerMetadata>,
    proxy: EventLoopProxy<UserEvent>,
) {
    thread::spawn(move || {
        let mut matched_res = Vec::new();
        let mut char_candidates = Vec::new();
        let mut unmatched = Vec::new();

        for path in paths {
            let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if let Some(res) = meta
                .resources
                .iter()
                .find(|r| archive_matches(&r.filename, fname))
            {
                let path_str = path.to_string_lossy().to_string();
                matched_res.push(serde_json::json!({
                    "id": res.id,
                    "path": path_str,
                    "sizeBytes": file_len(&path_str),
                }));
            } else if fname.to_ascii_lowercase().ends_with(".zip") {
                char_candidates.push(path);
            } else {
                unmatched.push(fname.to_string());
            }
        }

        let (matched_chars, invalid_zips) = inspect_local_character_zips(&char_candidates);
        unmatched.extend(invalid_zips);

        send_event(
            &proxy,
            "filesDropped",
            serde_json::json!({
                "characters": matched_chars,
                "resources": matched_res,
                "unmatched": unmatched,
            }),
        );
    });
}

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn spawn_install_worker(
    payload: Option<Arc<EmbeddedPayload>>,
    meta: Arc<InstallerMetadata>,
    approve_speech: bool,
    install_dir: String,
    characters: Vec<SelectedCharacter>,
    resources: Vec<SelectedItem>,
    cancel: Arc<AtomicBool>,
    proxy: EventLoopProxy<UserEvent>,
) {
    thread::spawn(move || {
        if characters.is_empty() {
            send_error(&proxy, "no_character", serde_json::json!({}), None, &install_dir);
            return;
        }

        for ch in &characters {
            if !is_valid_character_id(&ch.id) {
                send_error(
                    &proxy,
                    "invalid_character",
                    serde_json::json!({ "id": ch.id }),
                    None,
                    &install_dir,
                );
                return;
            }
            if let Some(ref p) = ch.path {
                if !Path::new(p).is_file() {
                    send_error(
                        &proxy,
                        "missing_file",
                        serde_json::json!({ "path": p }),
                        None,
                        &install_dir,
                    );
                    return;
                }
            } else if ch.download_url.as_deref().unwrap_or("").is_empty() {
                send_error(
                    &proxy,
                    "missing_file",
                    serde_json::json!({ "path": ch.filename.as_deref().unwrap_or(&ch.id) }),
                    None,
                    &install_dir,
                );
                return;
            }
        }
        for res in &resources {
            if !Path::new(&res.path).is_file() {
                send_error(
                    &proxy,
                    "missing_file",
                    serde_json::json!({ "path": res.path }),
                    None,
                    &install_dir,
                );
                return;
            }
        }

        let payload_bytes = payload.as_ref().map(|p| p.nsis_len).unwrap_or(0);
        let mut required = payload_bytes;
        for ch in &characters {
            required += match &ch.path {
                Some(p) => file_len(p),
                None => ch.size_bytes,
            };
        }
        for res in &resources {
            required += file_len(&res.path);
        }
        required = required + required / 5 + INSTALL_SPACE_MARGIN;
        if let Some(free) = available_bytes(Path::new(&install_dir)) {
            if free < required {
                send_error(
                    &proxy,
                    "disk_full",
                    serde_json::json!({ "required": required, "free": free }),
                    None,
                    &install_dir,
                );
                return;
            }
        }

        let remote_count = characters.iter().filter(|c| c.path.is_none()).count();
        let has_downloads = remote_count > 0;

        let Some(embedded) = payload else {
            // Preview mode (no embedded NSIS trailer): walk the real stages without writing to disk.
            if has_downloads {
                for (idx, ch) in characters.iter().filter(|c| c.path.is_none()).enumerate() {
                    let label = format!(
                        "{} ({}/{})",
                        if ch.name.is_empty() { &ch.id } else { &ch.name },
                        idx + 1,
                        remote_count
                    );
                    for step in [10u32, 22, 35] {
                        if cancel.load(Ordering::Relaxed) {
                            send_canceled(&proxy, &install_dir);
                            return;
                        }
                        send_progress(&proxy, Some(step), "downloading", false, Some(&label));
                        thread::sleep(Duration::from_millis(160));
                    }
                }
            }
            for pct in [42u32, 54, 62] {
                if cancel.load(Ordering::Relaxed) {
                    send_canceled(&proxy, &install_dir);
                    return;
                }
                send_progress(&proxy, Some(pct), "extracting", false, None);
                thread::sleep(Duration::from_millis(160));
            }
            send_progress(&proxy, None, "installing", true, None);
            for _ in 0..12 {
                if cancel.load(Ordering::Relaxed) {
                    send_canceled(&proxy, &install_dir);
                    return;
                }
                thread::sleep(Duration::from_millis(80));
            }
            send_event(
                &proxy,
                "installComplete",
                serde_json::json!({ "installDir": install_dir, "previewMode": true }),
            );
            return;
        };

        // Stage 1: Download any remote GitHub character packs into a temporary folder.
        let dl_temp = TempDirGuard(
            std::env::temp_dir().join(format!("vivian-setup-dl-{}", std::process::id())),
        );
        let mut staged_characters: Vec<(String, PathBuf)> = Vec::new();
        let mut remote_index = 0usize;

        for ch in &characters {
            if cancel.load(Ordering::Relaxed) {
                send_canceled(&proxy, &install_dir);
                return;
            }
            if let Some(ref local_path) = ch.path {
                staged_characters.push((ch.id.clone(), PathBuf::from(local_path)));
                continue;
            }
            remote_index += 1;
            let url = ch.download_url.as_deref().unwrap_or_default();
            let display = if ch.name.is_empty() { &ch.id } else { &ch.name };
            let detail_label = format!("{display} ({remote_index}/{remote_count})");
            let dest = dl_temp.0.join(format!("{}.zip", ch.id));

            let proxy_dl = proxy.clone();
            let base_pct = ((remote_index - 1) as f64 / remote_count as f64) * 35.0;
            let span_pct = 35.0 / remote_count as f64;
            let mut last_pct = (base_pct as u32).max(2);
            let mut last_emit = Instant::now();
            let mut last_bytes = 0u64;
            send_progress(
                &proxy,
                Some(last_pct),
                "downloading",
                false,
                Some(&detail_label),
            );

            match download_character_pack(
                url,
                &dest,
                ch.size_bytes,
                ch.sha256.as_deref(),
                &cancel,
                |done, total| {
                    let pct = if total > 0 {
                        let ratio = (done as f64 / total as f64).clamp(0.0, 1.0);
                        ((base_pct + ratio * span_pct) as u32).clamp(last_pct, 35)
                    } else {
                        last_pct
                    };
                    let should_emit = pct > last_pct
                        || (done != last_bytes && last_emit.elapsed() >= Duration::from_millis(300));
                    if should_emit {
                        last_pct = pct;
                        last_bytes = done;
                        last_emit = Instant::now();
                        let label = if total > 0 {
                            let done_mb = done as f64 / (1024.0 * 1024.0);
                            let total_mb = total as f64 / (1024.0 * 1024.0);
                            format!("{detail_label} · {done_mb:.1} / {total_mb:.1} MB")
                        } else if done > 0 {
                            let done_mb = done as f64 / (1024.0 * 1024.0);
                            format!("{detail_label} · {done_mb:.1} MB")
                        } else {
                            detail_label.clone()
                        };
                        send_progress(&proxy_dl, Some(pct), "downloading", false, Some(&label));
                    }
                },
            ) {
                Ok(()) => staged_characters.push((ch.id.clone(), dest)),
                Err(err) if err.is_canceled() => {
                    send_canceled(&proxy, &install_dir);
                    return;
                }
                Err(err) => {
                    send_error(
                        &proxy,
                        "download_failed",
                        serde_json::json!({ "name": display }),
                        err.detail().map(str::to_string),
                        &install_dir,
                    );
                    return;
                }
            }
        }

        // Stage 2: Extract embedded NSIS payload.
        let extract_start = if has_downloads { 36u32 } else { 5u32 };
        let extract_span = if has_downloads { 24.0 } else { 40.0 };
        send_progress(&proxy, Some(extract_start), "extracting", false, None);

        let proxy_extract = proxy.clone();
        let mut last_pct = extract_start;
        let extracted = match extract_nsis_payload(&embedded, &cancel, |ratio| {
            let pct = extract_start + (ratio * extract_span) as u32;
            if pct > last_pct {
                last_pct = pct;
                send_progress(&proxy_extract, Some(pct), "extracting", false, None);
            }
        }) {
            Ok(e) => e,
            Err(err) if err.is_canceled() => {
                send_canceled(&proxy, &install_dir);
                return;
            }
            Err(err) => {
                send_error(
                    &proxy,
                    "extract_failed",
                    serde_json::json!({}),
                    err.detail().map(str::to_string),
                    &install_dir,
                );
                return;
            }
        };

        let mut res_switches: Vec<(String, Option<String>)> = Vec::new();
        for spec in &meta.resources {
            let chosen = resources
                .iter()
                .find(|r| r.id == spec.id)
                .map(|r| r.path.clone());
            res_switches.push((spec.switch_name.clone(), chosen));
        }

        if cancel.load(Ordering::SeqCst) {
            send_canceled(&proxy, &install_dir);
            return;
        }
        #[cfg(windows)]
        let skip_speech = speech_trust::needs_approval() && (!approve_speech || {
            send_progress(&proxy, None, "speechApproval", true, None);
            !speech_trust::request_approval()
        });
        #[cfg(not(windows))]
        let skip_speech = { let _ = approve_speech; false };
        if cancel.load(Ordering::SeqCst) {
            send_canceled(&proxy, &install_dir);
            return;
        }
        #[cfg(windows)]
        if app_running() {
            send_progress(&proxy, None, "closing", true, None);
            if request_app_close(&Path::new(&install_dir).join("vivian.exe")) {
                let deadline = Instant::now() + Duration::from_secs(30);
                while Instant::now() < deadline && app_running() {
                    if cancel.load(Ordering::SeqCst) {
                        send_canceled(&proxy, &install_dir);
                        return;
                    }
                    thread::sleep(Duration::from_millis(500));
                }
            }
            if app_running() {
                send_error(&proxy, "app_running", serde_json::json!({}), None, &install_dir);
                return;
            }
        }
        let mut raw_args = format_nsis_external_starters_args(&install_dir, &res_switches);
        if skip_speech {
            raw_args.insert_str(0, "/SKIPVIVIANSPEECH ");
        }

        // Stage 3: Run NSIS silently (indeterminate bar).
        send_progress(&proxy, None, "installing", true, None);

        match run_nsis_command_cancellable(&extracted.exe_path, &raw_args, &cancel) {
            Ok(NsisRun::Finished(0)) => {
                // Stage 4: Copy all selected character packs into `<install_dir>/starter-characters/`.
                send_progress(&proxy, Some(95), "finalizing", false, None);
                if let Err(detail) =
                    stage_starter_characters(Path::new(&install_dir), &staged_characters)
                {
                    send_error(
                        &proxy,
                        "stage_characters_failed",
                        serde_json::json!({}),
                        Some(detail),
                        &install_dir,
                    );
                    return;
                }
                send_progress(&proxy, Some(100), "finalizing", false, None);
                send_event(
                    &proxy,
                    "installComplete",
                    serde_json::json!({ "installDir": install_dir, "previewMode": false, "speechSkipped": skip_speech }),
                );
            }
            Ok(NsisRun::Finished(code)) => {
                send_error(
                    &proxy,
                    "nsis_exit",
                    serde_json::json!({ "code": code }),
                    None,
                    &install_dir,
                );
            }
            Ok(NsisRun::Canceled) => {
                send_canceled(&proxy, &install_dir);
            }
            Err(detail) => {
                send_error(
                    &proxy,
                    "engine_start",
                    serde_json::json!({}),
                    Some(detail),
                    &install_dir,
                );
            }
        }
    });
}

#[cfg(target_os = "windows")]
fn report_startup_error(message: &str) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    let message: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
    let title: Vec<u16> = "Vivian Setup".encode_utf16().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(message.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn report_startup_error(message: &str) {
    eprintln!("{message}");
}

fn main() {
    #[cfg(windows)]
    speech_trust::handle_elevated_entry();
    let embedded = read_embedded_payload().map(Arc::new);

    // Preserve full silent CLI compatibility (`/S /VIVIAN ... /D=...`).
    if let Some(ref payload) = embedded {
        if let Some(exit_code) = try_run_silent_passthrough(payload) {
            std::process::exit(exit_code);
        }
    }

    let preview_mode = embedded.is_none();
    let payload_bytes = embedded.as_ref().map(|p| p.nsis_len).unwrap_or(0);
    let meta = Arc::new(
        embedded
            .as_ref()
            .map(|p| p.metadata.clone())
            .unwrap_or_else(InstallerMetadata::fallback),
    );

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let mut wb = WindowBuilder::new()
        .with_title(Lang::En.window_title(&meta.version))
        .with_inner_size(LogicalSize::new(720.0, 520.0))
        .with_min_inner_size(LogicalSize::new(660.0, 470.0))
        .with_decorations(false)
        .with_visible(false);

    if let Some(icon) = load_window_icon() {
        wb = wb.with_window_icon(Some(icon));
    }

    let window = match wb.build(&event_loop) {
        Ok(w) => w,
        Err(error) => {
            report_startup_error(&format!(
                "无法创建安装窗口。\nCould not create the setup window.\n\n{error}"
            ));
            std::process::exit(1);
        }
    };

    let rounded_frame = apply_windows_styling(&window);
    center_window(&window);

    let ipc_proxy = proxy.clone();
    let dd_proxy = proxy.clone();

    let webview_res = WebViewBuilder::new()
        .with_background_color((250, 247, 242, 255))
        .with_custom_protocol("vivian-setup".into(), |_id, req| {
            let path = req.uri().path();
            let (mime, bytes): (&str, &'static [u8]) = match path {
                "/" | "/index.html" => ("text/html; charset=utf-8", INDEX_HTML.as_bytes()),
                "/assets/icon.png" => ("image/png", APP_ICON_PNG),
                _ => {
                    return Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(Cow::Borrowed(b"Not Found".as_slice()))
                        .unwrap();
                }
            };
            Response::builder()
                .status(StatusCode::OK)
                .header(CONTENT_TYPE, mime)
                .body(Cow::Borrowed(bytes))
                .unwrap()
        })
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(UserEvent::Ipc(req.body().to_string()));
        })
        .with_drag_drop_handler(move |event| {
            match event {
                DragDropEvent::Enter { .. } => {
                    let _ = dd_proxy.send_event(UserEvent::DragHover(true));
                }
                DragDropEvent::Leave => {
                    let _ = dd_proxy.send_event(UserEvent::DragHover(false));
                }
                DragDropEvent::Drop { paths, .. } => {
                    let _ = dd_proxy.send_event(UserEvent::DragHover(false));
                    let _ = dd_proxy.send_event(UserEvent::FilesDropped(paths));
                }
                _ => {}
            }
            true
        })
        .with_url("http://vivian-setup.localhost/index.html")
        .build(&window);

    let webview = match webview_res {
        Ok(wv) => wv,
        Err(error) => {
            report_startup_error(&format!(
                "无法启动安装界面，请确认 Microsoft Edge WebView2 Runtime 已安装并可用。\nCould not start the setup UI. Please make sure Microsoft Edge WebView2 Runtime is installed.\n\n{error}"
            ));
            std::process::exit(1);
        }
    };

    // Failsafe reveal in case WebView loads slowly.
    let reveal_proxy = proxy.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(600));
        let _ = reveal_proxy.send_event(UserEvent::ShowWindow);
    });

    let mut shown = false;
    let mut installing = false;
    let mut lang = Lang::Zh;
    let mut active_cancel: Option<Arc<AtomicBool>> = None;
    let dialog_open = Arc::new(AtomicBool::new(false));

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if !installing && !dialog_open.load(Ordering::SeqCst) {
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::UserEvent(UserEvent::ShowWindow) => {
                if !shown {
                    shown = true;
                    window.set_visible(true);
                    window.set_focus();
                }
            }
            Event::UserEvent(UserEvent::EvalJs {
                script,
                install_finished,
            }) => {
                if install_finished {
                    installing = false;
                    active_cancel = None;
                }
                let _ = webview.evaluate_script(&script);
            }
            Event::UserEvent(UserEvent::DragHover(active)) => {
                send_event(&proxy, "dragHover", serde_json::json!({ "active": active }));
            }
            Event::UserEvent(UserEvent::FilesDropped(paths)) => {
                if !installing && !dialog_open.load(Ordering::SeqCst) {
                    handle_dropped_files(paths, Arc::clone(&meta), proxy.clone());
                }
            }
            Event::UserEvent(UserEvent::Ipc(raw)) => {
                let Ok(cmd) = serde_json::from_str::<ClientCommand>(&raw) else {
                    return;
                };
                match cmd {
                    ClientCommand::Ready { language } => {
                        lang = Lang::parse(language.as_deref().unwrap_or("zh"));
                        window.set_title(&lang.window_title(&meta.version));
                        let init = build_init_payload(
                            &meta,
                            preview_mode,
                            rounded_frame,
                            payload_bytes,
                        );
                        send_event(
                            &proxy,
                            "init",
                            serde_json::to_value(init).unwrap_or_default(),
                        );
                        if !shown {
                            shown = true;
                            window.set_visible(true);
                            window.set_focus();
                        }
                        spawn_local_scan(Arc::clone(&meta), proxy.clone());
                        spawn_github_scan(meta.github_repo.clone(), proxy.clone());
                    }
                    ClientCommand::SetLanguage { language } => {
                        lang = Lang::parse(&language);
                        window.set_title(&lang.window_title(&meta.version));
                    }
                    ClientCommand::Drag => {
                        let _ = window.drag_window();
                    }
                    ClientCommand::Minimize => {
                        window.set_minimized(true);
                    }
                    ClientCommand::Close => {
                        if !installing && !dialog_open.load(Ordering::SeqCst) {
                            *control_flow = ControlFlow::Exit;
                        }
                    }
                    ClientCommand::CancelInstall => {
                        if let Some(flag) = &active_cancel {
                            flag.store(true, Ordering::Relaxed);
                        }
                    }
                    ClientCommand::ScanGithubCharacters => {
                        if !installing {
                            spawn_github_scan(meta.github_repo.clone(), proxy.clone());
                        }
                    }
                    ClientCommand::BrowseLocalCharacters => {
                        if installing || dialog_open.swap(true, Ordering::SeqCst) {
                            return;
                        }
                        let p = proxy.clone();
                        let flag = Arc::clone(&dialog_open);
                        let start_dir = current_exe_dir();
                        let title = lang.pick(
                            "选择本地桌宠角色包（可多选）",
                            "Select local character pack ZIPs",
                            "ローカルのキャラクターパック ZIP を選択",
                        );
                        let filter_label = lang.pick(
                            "Vivian 角色包 (*.zip)",
                            "Vivian Character Pack (*.zip)",
                            "Vivian キャラクターパック (*.zip)",
                        );
                        let dlg = rfd::FileDialog::new()
                            .set_parent(&window)
                            .set_title(title)
                            .set_directory(&start_dir)
                            .add_filter(filter_label, &["zip"]);
                        send_event(&p, "dialogState", serde_json::json!({ "open": true }));
                        thread::spawn(move || {
                            let picked = dlg.pick_files();
                            flag.store(false, Ordering::SeqCst);
                            send_event(&p, "dialogState", serde_json::json!({ "open": false }));
                            if let Some(paths) = picked {
                                let (valid, invalid) = inspect_local_character_zips(&paths);
                                send_event(
                                    &p,
                                    "localCharactersAdded",
                                    serde_json::json!({
                                        "characters": valid,
                                        "invalid": invalid,
                                    }),
                                );
                            }
                        });
                    }
                    ClientCommand::BrowseResource { id } => {
                        if installing || dialog_open.swap(true, Ordering::SeqCst) {
                            return;
                        }
                        if let Some(spec) = meta.resources.iter().find(|r| r.id == id).cloned() {
                            let p = proxy.clone();
                            let flag = Arc::clone(&dialog_open);
                            let start_dir = current_exe_dir();
                            let label =
                                localized_resource_label(lang, &spec.id, &spec.label).to_string();
                            let title = lang
                                .pick("选择{}", "Select {}", "{} を選択")
                                .replace("{}", &label);
                            let dlg = rfd::FileDialog::new()
                                .set_parent(&window)
                                .set_title(title)
                                .set_directory(&start_dir)
                                .add_filter(
                                    format!("{} ({})", label, spec.filename),
                                    &["zip"],
                                );
                            send_event(&p, "dialogState", serde_json::json!({ "open": true }));
                            thread::spawn(move || {
                                let picked = dlg.pick_file();
                                flag.store(false, Ordering::SeqCst);
                                send_event(&p, "dialogState", serde_json::json!({ "open": false }));
                                if let Some(path) = picked {
                                    let fname = path
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or_default();
                                    if !archive_matches(&spec.filename, fname) {
                                        send_event(
                                            &p,
                                            "toast",
                                            serde_json::json!({
                                                "key": "toast_wrong_archive",
                                                "kind": "warn",
                                                "params": { "expected": spec.filename }
                                            }),
                                        );
                                    } else {
                                        let path_str = path.to_string_lossy().to_string();
                                        send_event(
                                            &p,
                                            "resourceSelected",
                                            serde_json::json!({
                                                "id": spec.id,
                                                "path": path_str,
                                                "sizeBytes": file_len(&path_str),
                                            }),
                                        );
                                    }
                                }
                            });
                        } else {
                            dialog_open.store(false, Ordering::SeqCst);
                        }
                    }
                    ClientCommand::BrowseInstallDir { current } => {
                        if installing || dialog_open.swap(true, Ordering::SeqCst) {
                            return;
                        }
                        let p = proxy.clone();
                        let flag = Arc::clone(&dialog_open);
                        let title = lang.pick(
                            "选择 Vivian 安装目录",
                            "Choose the Vivian install folder",
                            "Vivian のインストール先を選択",
                        );
                        let mut dlg = rfd::FileDialog::new()
                            .set_parent(&window)
                            .set_title(title);
                        let cur_path = PathBuf::from(&current);
                        if cur_path.is_dir() {
                            dlg = dlg.set_directory(&cur_path);
                        } else if let Some(parent) = cur_path.parent() {
                            if parent.is_dir() {
                                dlg = dlg.set_directory(parent);
                            }
                        }
                        send_event(&p, "dialogState", serde_json::json!({ "open": true }));
                        thread::spawn(move || {
                            let picked = dlg.pick_folder();
                            flag.store(false, Ordering::SeqCst);
                            send_event(&p, "dialogState", serde_json::json!({ "open": false }));
                            if let Some(mut folder) = picked {
                                let already_named_vivian = folder
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .map(|s| s.eq_ignore_ascii_case("vivian"))
                                    .unwrap_or(false);
                                if !already_named_vivian {
                                    folder = folder.join("Vivian");
                                }
                                let install_dir = folder.to_string_lossy().to_string();
                                let (free_bytes, existing_install) = dir_state(&install_dir);
                                send_event(
                                    &p,
                                    "installDirSelected",
                                    serde_json::json!({
                                        "installDir": install_dir,
                                        "freeBytes": free_bytes,
                                        "existingInstall": existing_install,
                                    }),
                                );
                            }
                        });
                    }
                    ClientCommand::StartInstall {
                        approve_speech,
                        install_dir,
                        characters,
                        resources,
                    } => {
                        if installing || dialog_open.load(Ordering::SeqCst) {
                            return;
                        }
                        installing = true;
                        let cancel = Arc::new(AtomicBool::new(false));
                        active_cancel = Some(Arc::clone(&cancel));
                        spawn_install_worker(
                            embedded.clone(),
                            Arc::clone(&meta),
                            approve_speech,
                            install_dir,
                            characters,
                            resources,
                            cancel,
                            proxy.clone(),
                        );
                    }
                    ClientCommand::OpenInstallDir { install_dir } => {
                        if !Path::new(&install_dir).is_dir() {
                            send_event(
                                &proxy,
                                "toast",
                                serde_json::json!({
                                    "key": "toast_dir_missing",
                                    "kind": "warn",
                                }),
                            );
                            return;
                        }
                        #[cfg(target_os = "windows")]
                        {
                            let _ = std::process::Command::new("explorer")
                                .arg(&install_dir)
                                .spawn();
                        }
                        #[cfg(not(target_os = "windows"))]
                        {
                            let _ = install_dir;
                        }
                    }
                    ClientCommand::OpenGithubReleases => {
                        #[cfg(target_os = "windows")]
                        {
                            let url = format!("https://github.com/{}/releases", meta.github_repo);
                            let _ = std::process::Command::new("explorer").arg(&url).spawn();
                        }
                    }
                }
            }
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn close_request_targets_only_our_test_executable() {
        use windows::{core::w, Win32::{Foundation::{HWND, LPARAM, LRESULT, WPARAM}, UI::WindowsAndMessaging::*}};
        unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            DefWindowProcW(hwnd, msg, w, l)
        }
        let exe = std::env::current_exe().unwrap();
        unsafe {
            let class = WNDCLASSW {
                lpszClassName: w!("Tauri Window"),
                lpfnWndProc: Some(proc),
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&class), 0);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(), class.lpszClassName, w!("Setup unit test"),
                WINDOW_STYLE::default(), 0, 0, 1, 1, None, None, None, None,
            ).unwrap();
            let mut msg = MSG::default();
            assert!(!request_app_close(&exe.with_extension("missing")));
            assert!(!PeekMessageW(&mut msg, Some(hwnd), WM_CLOSE, WM_CLOSE, PM_REMOVE).as_bool());
            assert!(request_app_close(&exe));
            assert!(PeekMessageW(&mut msg, Some(hwnd), WM_CLOSE, WM_CLOSE, PM_REMOVE).as_bool());
            DestroyWindow(hwnd).unwrap();
            UnregisterClassW(class.lpszClassName, None).unwrap();
        }
    }

    #[test]
    fn reads_install_messages_from_webview() {
        let start = r#"{"cmd":"startInstall","installDir":"G:\\Some Folder\\Vivian","characters":[{"id":"nana","name":"Nana","path":"Nana.zip","sizeBytes":123}],"resources":[]}"#;
        assert!(matches!(
            serde_json::from_str::<ClientCommand>(start).unwrap(),
            ClientCommand::StartInstall { install_dir, characters, approve_speech: false, .. }
                if install_dir == r"G:\Some Folder\Vivian" && characters[0].id == "nana"
        ));
        let remote_start = r#"{"cmd":"startInstall","approveSpeech":true,"installDir":"G:\\Vivian","characters":[{"id":"my-cat","name":"My Cat","downloadUrl":"https://github.com/SpacervalLam/Vivian-ai-desktop-pet/releases/download/v1.0.19/Vivian-character-my-cat-1.0.0.zip","sizeBytes":2048}],"resources":[]}"#;
        assert!(matches!(
            serde_json::from_str::<ClientCommand>(remote_start).unwrap(),
            ClientCommand::StartInstall { characters, approve_speech: true, .. }
                if characters[0].id == "my-cat" && characters[0].path.is_none() && characters[0].download_url.is_some()
        ));
    }

    #[test]
    fn reads_ready_language_and_optional_commands() {
        assert!(matches!(
            serde_json::from_str::<ClientCommand>(r#"{"cmd":"ready","language":"en-US"}"#).unwrap(),
            ClientCommand::Ready { language: Some(tag) } if tag == "en-US"
        ));
        assert!(matches!(
            serde_json::from_str::<ClientCommand>(r#"{"cmd":"scanGithubCharacters"}"#).unwrap(),
            ClientCommand::ScanGithubCharacters
        ));
        assert!(matches!(
            serde_json::from_str::<ClientCommand>(r#"{"cmd":"browseLocalCharacters"}"#).unwrap(),
            ClientCommand::BrowseLocalCharacters
        ));
        assert!(matches!(
            serde_json::from_str::<ClientCommand>(r#"{"cmd":"cancelInstall"}"#).unwrap(),
            ClientCommand::CancelInstall
        ));
        assert_eq!(Lang::parse("ja-JP"), Lang::Ja);
        assert_eq!(Lang::parse("en-GB"), Lang::En);
        assert_eq!(Lang::parse("zh-TW"), Lang::Zh);
        assert_eq!(Lang::Zh.window_title("1.0.19"), "Vivian 1.0.19 安装程序");
        assert_eq!(Lang::En.window_title("1.0.19"), "Vivian 1.0.19 Setup");
        assert_eq!(Lang::Ja.window_title("1.0.19"), "Vivian 1.0.19 インストーラー");
        assert_eq!(
            localized_resource_label(Lang::En, "fonts", "手写字体包"),
            "Handwriting Fonts Pack"
        );
    }
}
