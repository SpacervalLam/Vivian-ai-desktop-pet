#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod payload;

use payload::{
    current_exe_dir, default_install_dir, extract_nsis_payload, find_nearby_file,
    format_nsis_raw_args, read_embedded_payload, run_nsis_command,
    try_run_silent_passthrough, EmbeddedPayload, InstallerMetadata,
};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Icon, Window, WindowBuilder};
use wry::http::{header::CONTENT_TYPE, Response, StatusCode};
use wry::{DragDropEvent, WebViewBuilder};

const INDEX_HTML: &str = include_str!("../ui/index.html");
const APP_ICON_PNG: &[u8] = include_bytes!("../../icons/128x128.png");
const AVATAR_VIVIAN: &[u8] = include_bytes!("../../../public/icons/charaters/vivian.webp");
const AVATAR_NANA: &[u8] = include_bytes!("../../../public/icons/charaters/nana.webp");
const AVATAR_CHATGPT: &[u8] =
    include_bytes!("../../../character-packs/chatgpt/assets/icons/charaters/chatgpt.webp");
const AVATAR_CLAUDE: &[u8] =
    include_bytes!("../../../character-packs/claude/assets/icons/charaters/claude.webp");
const AVATAR_DEEPSEEK: &[u8] =
    include_bytes!("../../../character-packs/deepseek/assets/icons/charaters/deepseek.webp");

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
    Ready,
    Drag,
    Minimize,
    Close,
    Rescan,
    BrowseCharacter {
        id: String,
    },
    BrowseResource {
        id: String,
    },
    BrowseInstallDir {
        current: String,
    },
    StartInstall {
        install_dir: String,
        characters: Vec<SelectedItem>,
        resources: Vec<SelectedItem>,
    },
    LaunchApp {
        install_dir: String,
    },
}

#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct SelectedItem {
    id: String,
    path: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct InitialCharacterState {
    id: String,
    name: String,
    subtitle: String,
    accent: String,
    filename: String,
    path: Option<String>,
    checked: bool,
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
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct InitPayload {
    version: String,
    product_name: String,
    install_dir: String,
    exe_dir: String,
    preview_mode: bool,
    characters: Vec<InitialCharacterState>,
    resources: Vec<InitialResourceState>,
}

fn send_event(proxy: &EventLoopProxy<UserEvent>, event_type: &str, data: serde_json::Value) {
    let envelope = serde_json::json!({ "type": event_type, "data": data });
    if let Ok(json) = serde_json::to_string(&envelope) {
        let js = format!("window.__onInstallerEvent && window.__onInstallerEvent({json});");
        let _ = proxy.send_event(UserEvent::EvalJs {
            script: js,
            install_finished: matches!(event_type, "installComplete" | "installError"),
        });
    }
}

fn build_init_payload(meta: &InstallerMetadata, preview_mode: bool) -> InitPayload {
    let exe_dir = current_exe_dir();
    let characters = meta
        .characters
        .iter()
        .map(|c| {
            let found = find_nearby_file(&exe_dir, &c.filename);
            let checked = found.is_some();
            InitialCharacterState {
                id: c.id.clone(),
                name: c.name.clone(),
                subtitle: c.subtitle.clone(),
                accent: c.accent.clone(),
                filename: c.filename.clone(),
                path: found,
                checked,
            }
        })
        .collect();

    let resources = meta
        .resources
        .iter()
        .map(|r| {
            let found = find_nearby_file(&exe_dir, &r.filename);
            let checked = found.is_some();
            InitialResourceState {
                id: r.id.clone(),
                label: r.label.clone(),
                description: r.description.clone(),
                filename: r.filename.clone(),
                path: found,
                checked,
            }
        })
        .collect();

    InitPayload {
        version: meta.version.clone(),
        product_name: meta.product_name.clone(),
        install_dir: default_install_dir(),
        exe_dir: exe_dir.to_string_lossy().to_string(),
        preview_mode,
        characters,
        resources,
    }
}

#[cfg(target_os = "windows")]
fn apply_windows_styling(window: &Window) {
    use tao::platform::windows::WindowExtWindows;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
        DWMWCP_ROUND,
    };

    let hwnd = HWND(window.hwnd() as *mut _);
    unsafe {
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            std::mem::size_of_val(&corner) as u32,
        );
        let dark: i32 = 0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const _,
            std::mem::size_of_val(&dark) as u32,
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn apply_windows_styling(_window: &Window) {}

fn center_window(window: &Window) {
    if let Some(monitor) = window.current_monitor().or_else(|| window.primary_monitor()) {
        let mon_pos = monitor.position();
        let mon_size = monitor.size();
        let win_size = window.outer_size();
        let x = mon_pos.x + ((mon_size.width as i32 - win_size.width as i32) / 2).max(0);
        let y = mon_pos.y + ((mon_size.height as i32 - win_size.height as i32) / 2).max(0);
        window.set_outer_position(PhysicalPosition::new(x, y));
    }
}

fn load_window_icon() -> Option<Icon> {
    // Minimal icon fallback; Explorer/taskbar already use the embedded .rc icon.
    None
}

fn handle_dropped_files(
    paths: Vec<PathBuf>,
    meta: &InstallerMetadata,
    proxy: &EventLoopProxy<UserEvent>,
) {
    let mut matched_chars = Vec::new();
    let mut matched_res = Vec::new();
    let mut unmatched = Vec::new();

    for path in paths {
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let path_str = path.to_string_lossy().to_string();
        if let Some(ch) = meta
            .characters
            .iter()
            .find(|c| c.filename.eq_ignore_ascii_case(fname))
        {
            matched_chars.push(serde_json::json!({
                "id": ch.id,
                "name": ch.name,
                "path": path_str,
            }));
        } else if let Some(res) = meta
            .resources
            .iter()
            .find(|r| r.filename.eq_ignore_ascii_case(fname))
        {
            matched_res.push(serde_json::json!({
                "id": res.id,
                "label": res.label,
                "path": path_str,
            }));
        } else {
            unmatched.push(fname.to_string());
        }
    }

    send_event(
        proxy,
        "filesDropped",
        serde_json::json!({
            "characters": matched_chars,
            "resources": matched_res,
            "unmatched": unmatched,
        }),
    );
}

fn spawn_install_worker(
    payload: Option<Arc<EmbeddedPayload>>,
    meta: Arc<InstallerMetadata>,
    install_dir: String,
    characters: Vec<SelectedItem>,
    resources: Vec<SelectedItem>,
    proxy: EventLoopProxy<UserEvent>,
) {
    thread::spawn(move || {
        if characters.is_empty() {
            send_event(
                &proxy,
                "installError",
                serde_json::json!({ "message": "请至少选择一个桌宠角色包后再开始安装。" }),
            );
            return;
        }

        for ch in &characters {
            if !Path::new(&ch.path).is_file() {
                send_event(
                    &proxy,
                    "installError",
                    serde_json::json!({ "message": format!("找不到角色包文件：{}", ch.path) }),
                );
                return;
            }
        }
        for res in &resources {
            if !Path::new(&res.path).is_file() {
                send_event(
                    &proxy,
                    "installError",
                    serde_json::json!({ "message": format!("找不到可选资源包文件：{}", res.path) }),
                );
                return;
            }
        }

        let Some(embedded) = payload else {
            // Preview mode (no embedded NSIS trailer): animate through stages cleanly.
            let stages = [
                (12, "正在准备安装引擎..."),
                (34, "正在解压 Vivian 核心程序..."),
                (62, "正在配置选定的桌宠角色包..."),
                (85, "正在校验并安装可选资源..."),
                (100, "安装完成（预览模式）"),
            ];
            for (pct, label) in stages {
                send_event(
                    &proxy,
                    "installProgress",
                    serde_json::json!({ "percent": pct, "stage": label }),
                );
                thread::sleep(Duration::from_millis(450));
            }
            send_event(
                &proxy,
                "installComplete",
                serde_json::json!({
                    "installDir": install_dir,
                    "previewMode": true,
                }),
            );
            return;
        };

        send_event(
            &proxy,
            "installProgress",
            serde_json::json!({ "percent": 5, "stage": "正在准备安装引擎..." }),
        );

        let proxy_extract = proxy.clone();
        let mut last_pct = 5u32;
        let extracted = match extract_nsis_payload(&embedded, |ratio| {
            let pct = 5 + (ratio * 30.0) as u32;
            if pct > last_pct {
                last_pct = pct;
                send_event(
                    &proxy_extract,
                    "installProgress",
                    serde_json::json!({ "percent": pct, "stage": "正在准备安装引擎..." }),
                );
            }
        }) {
            Ok(e) => e,
            Err(err) => {
                send_event(
                    &proxy,
                    "installError",
                    serde_json::json!({ "message": err }),
                );
                return;
            }
        };

        let mut char_switches: Vec<(String, String)> = Vec::new();
        for ch in &characters {
            if let Some(spec) = meta.characters.iter().find(|s| s.id == ch.id) {
                char_switches.push((spec.switch_name.clone(), ch.path.clone()));
            }
        }

        let mut res_switches: Vec<(String, Option<String>)> = Vec::new();
        for spec in &meta.resources {
            let chosen = resources
                .iter()
                .find(|r| r.id == spec.id)
                .map(|r| r.path.clone());
            res_switches.push((spec.switch_name.clone(), chosen));
        }

        let raw_args = format_nsis_raw_args(&install_dir, &char_switches, &res_switches);

        send_event(
            &proxy,
            "installProgress",
            serde_json::json!({ "percent": 38, "stage": "正在安装 Vivian 核心程序..." }),
        );

        // Background smooth progress ticker while NSIS executes silently.
        let done_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done_clone = Arc::clone(&done_flag);
        let proxy_tick = proxy.clone();
        let has_resources = !resources.is_empty();
        let ticker = thread::spawn(move || {
            let mut pct: u32 = 38;
            while !done_clone.load(std::sync::atomic::Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(260));
                if done_clone.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                if pct < 93 {
                    pct += if pct < 65 { 3 } else if pct < 82 { 2 } else { 1 };
                    let stage = if pct < 62 {
                        "正在安装 Vivian 核心程序..."
                    } else if pct < 80 {
                        "正在配置桌宠角色包与快捷方式..."
                    } else if has_resources {
                        "正在校验并写入可选资源包..."
                    } else {
                        "正在完成最后配置..."
                    };
                    send_event(
                        &proxy_tick,
                        "installProgress",
                        serde_json::json!({ "percent": pct, "stage": stage }),
                    );
                }
            }
        });

        let result = run_nsis_command(&extracted.exe_path, &raw_args);
        done_flag.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = ticker.join();

        match result {
            Ok(0) => {
                send_event(
                    &proxy,
                    "installProgress",
                    serde_json::json!({ "percent": 100, "stage": "安装完成" }),
                );
                send_event(
                    &proxy,
                    "installComplete",
                    serde_json::json!({
                        "installDir": install_dir,
                        "previewMode": false,
                    }),
                );
            }
            Ok(code) => {
                send_event(
                    &proxy,
                    "installError",
                    serde_json::json!({
                        "message": format!("安装引擎返回错误（代码 {code}）。请确认目标目录可写、Vivian 未在运行，且所选 ZIP 与当前版本匹配。")
                    }),
                );
            }
            Err(err) => {
                send_event(
                    &proxy,
                    "installError",
                    serde_json::json!({ "message": err }),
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
    let title: Vec<u16> = "Vivian 安装程序".encode_utf16().chain(Some(0)).collect();
    unsafe { MessageBoxW(None, PCWSTR(message.as_ptr()), PCWSTR(title.as_ptr()), MB_OK | MB_ICONERROR); }
}

#[cfg(not(target_os = "windows"))]
fn report_startup_error(message: &str) {
    eprintln!("{message}");
}

fn main() {
    let embedded = read_embedded_payload().map(Arc::new);

    // Preserve full silent CLI compatibility (`/S /VIVIAN ... /D=...`).
    if let Some(ref payload) = embedded {
        if let Some(exit_code) = try_run_silent_passthrough(payload) {
            std::process::exit(exit_code);
        }
    }

    let preview_mode = embedded.is_none();
    let meta = Arc::new(
        embedded
            .as_ref()
            .map(|p| p.metadata.clone())
            .unwrap_or_else(InstallerMetadata::fallback),
    );

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let mut wb = WindowBuilder::new()
        .with_title(format!("Vivian {} 安装程序", meta.version))
        .with_inner_size(LogicalSize::new(680.0, 440.0))
        .with_resizable(false)
        .with_decorations(false)
        .with_visible(false);

    if let Some(icon) = load_window_icon() {
        wb = wb.with_window_icon(Some(icon));
    }

    let window = match wb.build(&event_loop) {
        Ok(w) => w,
        Err(error) => {
            report_startup_error(&format!("无法创建安装窗口：{error}"));
            std::process::exit(1);
        }
    };

    apply_windows_styling(&window);
    center_window(&window);

    let ipc_proxy = proxy.clone();
    let dd_proxy = proxy.clone();

    let webview_res = WebViewBuilder::new()
        .with_background_color((250, 246, 239, 255))
        .with_custom_protocol("vivian-setup".into(), |_id, req| {
            let path = req.uri().path();
            let (mime, bytes): (&str, &'static [u8]) = match path {
                "/" | "/index.html" => ("text/html; charset=utf-8", INDEX_HTML.as_bytes()),
                "/assets/icon.png" => ("image/png", APP_ICON_PNG),
                "/assets/vivian.webp" => ("image/webp", AVATAR_VIVIAN),
                "/assets/nana.webp" => ("image/webp", AVATAR_NANA),
                "/assets/chatgpt.webp" => ("image/webp", AVATAR_CHATGPT),
                "/assets/claude.webp" => ("image/webp", AVATAR_CLAUDE),
                "/assets/deepseek.webp" => ("image/webp", AVATAR_DEEPSEEK),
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
            report_startup_error(&format!("无法启动安装界面。请确认 Microsoft Edge WebView2 Runtime 已安装并可用。\n\n{error}"));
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

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if !installing { *control_flow = ControlFlow::Exit; }
            }
            Event::UserEvent(UserEvent::ShowWindow) => {
                if !shown {
                    shown = true;
                    window.set_visible(true);
                    window.set_focus();
                }
            }
            Event::UserEvent(UserEvent::EvalJs { script, install_finished }) => {
                if install_finished { installing = false; }
                let _ = webview.evaluate_script(&script);
            }
            Event::UserEvent(UserEvent::DragHover(active)) => {
                send_event(&proxy, "dragHover", serde_json::json!({ "active": active }));
            }
            Event::UserEvent(UserEvent::FilesDropped(paths)) => {
                handle_dropped_files(paths, &meta, &proxy);
            }
            Event::UserEvent(UserEvent::Ipc(raw)) => {
                let Ok(cmd) = serde_json::from_str::<ClientCommand>(&raw) else {
                    return;
                };
                match cmd {
                    ClientCommand::Ready => {
                        let init = build_init_payload(&meta, preview_mode);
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
                    }
                    ClientCommand::Drag => {
                        let _ = window.drag_window();
                    }
                    ClientCommand::Minimize => {
                        window.set_minimized(true);
                    }
                    ClientCommand::Close => {
                        if !installing { *control_flow = ControlFlow::Exit; }
                    }
                    ClientCommand::Rescan => {
                        let init = build_init_payload(&meta, preview_mode);
                        send_event(
                            &proxy,
                            "rescanResult",
                            serde_json::to_value(init).unwrap_or_default(),
                        );
                    }
                    ClientCommand::BrowseCharacter { id } => {
                        if let Some(spec) = meta.characters.iter().find(|c| c.id == id).cloned() {
                            let p = proxy.clone();
                            let start_dir = current_exe_dir();
                            thread::spawn(move || {
                                let picked = rfd::FileDialog::new()
                                    .set_title(format!("选择 {} 的角色包", spec.name))
                                    .set_directory(&start_dir)
                                    .add_filter(
                                        format!("{} 角色包 ({})", spec.name, spec.filename),
                                        &["zip"],
                                    )
                                    .pick_file();
                                if let Some(path) = picked {
                                    let fname = path
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or_default();
                                    if !fname.eq_ignore_ascii_case(&spec.filename) {
                                        send_event(
                                            &p,
                                            "toast",
                                            serde_json::json!({
                                                "kind": "warn",
                                                "message": format!("请选择对应的角色包文件：{}", spec.filename)
                                            }),
                                        );
                                    } else {
                                        send_event(
                                            &p,
                                            "characterSelected",
                                            serde_json::json!({
                                                "id": spec.id,
                                                "path": path.to_string_lossy().to_string()
                                            }),
                                        );
                                    }
                                }
                            });
                        }
                    }
                    ClientCommand::BrowseResource { id } => {
                        if let Some(spec) = meta.resources.iter().find(|r| r.id == id).cloned() {
                            let p = proxy.clone();
                            let start_dir = current_exe_dir();
                            thread::spawn(move || {
                                let picked = rfd::FileDialog::new()
                                    .set_title(format!("选择{}", spec.label))
                                    .set_directory(&start_dir)
                                    .add_filter(
                                        format!("{} ({})", spec.label, spec.filename),
                                        &["zip"],
                                    )
                                    .pick_file();
                                if let Some(path) = picked {
                                    let fname = path
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or_default();
                                    if !fname.eq_ignore_ascii_case(&spec.filename) {
                                        send_event(
                                            &p,
                                            "toast",
                                            serde_json::json!({
                                                "kind": "warn",
                                                "message": format!("请选择配套的资源包文件：{}", spec.filename)
                                            }),
                                        );
                                    } else {
                                        send_event(
                                            &p,
                                            "resourceSelected",
                                            serde_json::json!({
                                                "id": spec.id,
                                                "path": path.to_string_lossy().to_string()
                                            }),
                                        );
                                    }
                                }
                            });
                        }
                    }
                    ClientCommand::BrowseInstallDir { current } => {
                        let p = proxy.clone();
                        thread::spawn(move || {
                            let mut dlg = rfd::FileDialog::new().set_title("选择 Vivian 安装目录");
                            let cur_path = PathBuf::from(&current);
                            if cur_path.is_dir() {
                                dlg = dlg.set_directory(&cur_path);
                            } else if let Some(parent) = cur_path.parent() {
                                if parent.is_dir() {
                                    dlg = dlg.set_directory(parent);
                                }
                            }
                            if let Some(mut folder) = dlg.pick_folder() {
                                let already_named_vivian = folder
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .map(|s| s.eq_ignore_ascii_case("vivian"))
                                    .unwrap_or(false);
                                if !already_named_vivian {
                                    folder = folder.join("Vivian");
                                }
                                send_event(
                                    &p,
                                    "installDirSelected",
                                    serde_json::json!({
                                        "installDir": folder.to_string_lossy().to_string()
                                    }),
                                );
                            }
                        });
                    }
                    ClientCommand::StartInstall {
                        install_dir,
                        characters,
                        resources,
                    } => {
                        if installing { return; }
                        installing = true;
                        spawn_install_worker(
                            embedded.clone(),
                            Arc::clone(&meta),
                            install_dir,
                            characters,
                            resources,
                            proxy.clone(),
                        );
                    }
                    ClientCommand::LaunchApp { install_dir } => {
                        if installing { return; }
                        let exe = Path::new(&install_dir).join("vivian.exe");
                        if exe.is_file() {
                            let _ = std::process::Command::new(&exe)
                                .current_dir(&install_dir)
                                .spawn();
                        }
                        *control_flow = ControlFlow::Exit;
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

    #[test]
    fn reads_install_and_launch_messages_from_webview() {
        let start = r#"{"cmd":"startInstall","installDir":"G:\\Some Folder\\Vivian","characters":[{"id":"nana","path":"Nana.zip"}],"resources":[]}"#;
        assert!(matches!(
            serde_json::from_str::<ClientCommand>(start).unwrap(),
            ClientCommand::StartInstall { install_dir, characters, .. }
                if install_dir == r"G:\Some Folder\Vivian" && characters[0].id == "nana"
        ));
        let launch = r#"{"cmd":"launchApp","installDir":"G:\\Some Folder\\Vivian"}"#;
        assert!(matches!(
            serde_json::from_str::<ClientCommand>(launch).unwrap(),
            ClientCommand::LaunchApp { install_dir } if install_dir == r"G:\Some Folder\Vivian"
        ));
    }
}
