use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

use tauri::{AppHandle, Webview, Wry};
use webview2_com::{
    ExecuteScriptCompletedHandler,
    Microsoft::Web::WebView2::Win32::{
        ICoreWebView2, ICoreWebView2Environment8, ICoreWebView2ProcessFailedEventArgs2,
        ICoreWebView2_2, COREWEBVIEW2_PROCESS_FAILED_KIND,
        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED, COREWEBVIEW2_PROCESS_FAILED_REASON,
        COREWEBVIEW2_PROCESS_FAILED_REASON_OUT_OF_MEMORY, COREWEBVIEW2_PROCESS_KIND,
    },
    ProcessFailedEventHandler,
};
use windows::{
    core::{w, Interface},
    Win32::{
        Foundation::{HANDLE, HWND},
        System::{
            ProcessStatus::{
                GetPerformanceInfo, GetProcessMemoryInfo, PERFORMANCE_INFORMATION,
                PROCESS_MEMORY_COUNTERS_EX,
            },
            Threading::{GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
        UI::WindowsAndMessaging::{IsIconic, IsWindow, IsWindowVisible},
    },
};

const POLL: Duration = Duration::from_secs(3);
const PROBE_TIMEOUT: Duration = Duration::from_secs(21);
const LOAD_GRACE: Duration = Duration::from_secs(45);
const STABLE_AFTER_RELOAD: Duration = Duration::from_secs(60);
const MEMORY_SAMPLE: Duration = Duration::from_secs(60);
const MIB: usize = 1024 * 1024;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static WINDOWS: RefCell<HashMap<u64, Renderer>> = RefCell::default();
    static LAST_TICK: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    BrowserExited,
    RendererExited,
    ProbeTimedOut,
}

struct Renderer {
    label: String,
    hwnd: HWND,
    core: ICoreWebView2,
    health: Health,
}

struct Health {
    visible: bool,
    since: Option<Instant>,
    deadline: Instant,
    probe: u64,
    pending: bool,
    reloaded: bool,
    failure: Option<Failure>,
}

impl Health {
    fn new(now: Instant) -> Self {
        Self {
            visible: false,
            since: None,
            deadline: now + LOAD_GRACE,
            probe: 0,
            pending: false,
            reloaded: false,
            failure: None,
        }
    }

    fn set_visibility(&mut self, visible: bool, now: Instant, resumed: bool) {
        if visible != self.visible || resumed {
            self.visible = visible;
            self.since = None;
            self.deadline = now + LOAD_GRACE;
            self.invalidate_probe();
        }
    }

    fn invalidate_probe(&mut self) {
        self.probe += 1;
        self.pending = false;
    }

    fn failure(&self, now: Instant) -> Option<Failure> {
        // A shared browser exit invalidates the controller even while its window is hidden.
        if self.failure == Some(Failure::BrowserExited) {
            return self.failure;
        }
        if !self.visible {
            return None;
        }
        self.failure
            .or_else(|| (now >= self.deadline).then_some(Failure::ProbeTimedOut))
    }

    fn reloading(&mut self, now: Instant) {
        self.reloaded = true;
        self.since = None;
        self.failure = None;
        self.deadline = now + LOAD_GRACE;
        self.invalidate_probe();
    }

    fn answered(&mut self, probe: u64, healthy: bool, now: Instant) {
        if self.probe != probe {
            return;
        }
        self.pending = false;
        if healthy && self.failure.is_none() {
            self.deadline = now + PROBE_TIMEOUT;
            let since = self.since.get_or_insert(now);
            if now.duration_since(*since) >= STABLE_AFTER_RELOAD {
                self.reloaded = false;
            }
        } else {
            self.since = None;
        }
    }
}

pub(super) fn register(webview: Webview<Wry>) {
    let Ok(hwnd) = webview.window().hwnd() else {
        return;
    };
    let label = webview.label().to_string();
    let hwnd_value = hwnd.0 as usize;
    let _ = webview.with_webview(move |platform| {
        let Ok(core) = (unsafe { platform.controller().CoreWebView2() }) else {
            return;
        };
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let hwnd = HWND(hwnd_value as _);
        let mut token = 0;
        let handler =
            ProcessFailedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                unsafe { args.ProcessFailedKind(&mut kind)? };
                let mut reason = COREWEBVIEW2_PROCESS_FAILED_REASON::default();
                let mut exit_code = 0;
                if let Ok(details) = args.cast::<ICoreWebView2ProcessFailedEventArgs2>() {
                    let _ = unsafe { details.Reason(&mut reason) };
                    let _ = unsafe { details.ExitCode(&mut exit_code) };
                }
                WINDOWS.with_borrow_mut(|windows| {
                let Some(window) = windows.get_mut(&id) else { return };
                tracing::warn!(label = %window.label, kind = kind.0, reason = reason.0,
                    out_of_memory = reason == COREWEBVIEW2_PROCESS_FAILED_REASON_OUT_OF_MEMORY, exit_code,
                    "[recovery] WebView2 ProcessFailed");
                if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
                    window.health.failure = Some(Failure::BrowserExited);
                } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                    && window.health.failure != Some(Failure::BrowserExited)
                {
                    window.health.failure = Some(Failure::RendererExited);
                }
            });
                Ok(())
            }));
        if let Err(error) = unsafe { core.add_ProcessFailed(&handler, &mut token) } {
            tracing::warn!(%label, %error, "[recovery] 订阅 WebView2 ProcessFailed 失败");
        }
        WINDOWS.with_borrow_mut(|windows| {
            windows.insert(
                id,
                Renderer {
                    label,
                    hwnd,
                    core,
                    health: Health::new(Instant::now()),
                },
            );
        });
    });
}

pub(crate) fn window_destroyed(label: &str) {
    // A WebView2 release may reenter its callbacks, so drop COM references outside the borrow.
    let removed = WINDOWS.with_borrow_mut(|windows| {
        let id = windows
            .iter()
            .find_map(|(id, window)| (window.label == label).then_some(*id));
        id.and_then(|id| windows.remove(&id))
    });
    drop(removed);
}

pub(super) fn start(app: &AppHandle) {
    let app = app.clone();
    let result = thread::Builder::new()
        .name("vivian-webview-health".into())
        .spawn(move || {
            let pending = Arc::new(AtomicBool::new(false));
            let mut sample_at = Instant::now() + POLL;
            while !crate::commands::window::APP_EXITING.load(Ordering::Acquire) {
                if !pending.swap(true, Ordering::AcqRel) {
                    let completed = Arc::clone(&pending);
                    let handle = app.clone();
                    let now = Instant::now();
                    let sample = now >= sample_at;
                    if sample {
                        sample_at = now + MEMORY_SAMPLE;
                    }
                    if app
                        .run_on_main_thread(move || {
                            if !crate::commands::window::APP_EXITING.load(Ordering::Acquire) {
                                tick(&handle, sample);
                            }
                            completed.store(false, Ordering::Release);
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                thread::sleep(POLL);
            }
        });
    if let Err(error) = result {
        tracing::warn!(%error, "[recovery] 无法启动 WebView2 健康探测");
    }
}

fn tick(app: &AppHandle, sample: bool) {
    let now = Instant::now();
    let resumed = LAST_TICK
        .with(|last| last.replace(Some(now)))
        .is_some_and(|last| now.duration_since(last) >= 3 * POLL);
    let mut removed = Vec::new();
    let mut failures = Vec::new();
    let mut probes = Vec::new();
    let mut cores = Vec::new();
    WINDOWS.with_borrow_mut(|windows| {
        let closed: Vec<_> = windows
            .iter()
            .filter_map(|(id, window)| {
                (!unsafe { IsWindow(Some(window.hwnd)).as_bool() }).then_some(*id)
            })
            .collect();
        removed.extend(closed.into_iter().filter_map(|id| windows.remove(&id)));
        for (&id, window) in windows.iter_mut() {
            let parked_edge_menu = window.label == "edge_menu" && !crate::edge_menu::is_menu_open();
            let visible = !parked_edge_menu
                && unsafe {
                    IsWindowVisible(window.hwnd).as_bool() && !IsIconic(window.hwnd).as_bool()
                };
            let health = &mut window.health;
            health.set_visibility(visible, now, resumed);
            if sample {
                cores.push(window.core.clone());
            }
            if let Some(failure) = health.failure(now) {
                failures.push((
                    id,
                    window.label.clone(),
                    failure,
                    health.reloaded,
                    window.core.clone(),
                ));
            } else if visible && !health.pending {
                health.probe += 1;
                health.pending = true;
                probes.push((id, health.probe, window.core.clone()));
            }
        }
    });
    drop(removed);

    if failures.len() > 1
        || failures
            .iter()
            .any(|(_, _, failure, reloaded, _)| *failure == Failure::BrowserExited || *reloaded)
    {
        let affected: Vec<_> = failures
            .iter()
            .map(|(_, label, cause, _, _)| (label, cause))
            .collect();
        tracing::error!(?affected, "[recovery] 主界面无法恢复，请求重启 Vivian");
        super::recover(app);
        return;
    }
    if let Some((id, label, failure, _, core)) = failures.pop() {
        WINDOWS.with_borrow_mut(|windows| {
            if let Some(window) = windows.get_mut(&id) {
                window.health.reloading(now);
            }
        });
        tracing::warn!(%label, ?failure, "[recovery] 尝试重新加载窗口的 WebView2");
        if let Err(error) = unsafe { core.Reload() } {
            tracing::error!(%label, %error, "[recovery] 重新加载失败，请求重启 Vivian");
            super::recover(app);
            return;
        }
    }
    for (id, probe, core) in probes {
        probe_renderer(id, probe, &core);
    }
    if sample {
        let pids = browser_processes(cores);
        let _ = thread::Builder::new()
            .name("vivian-memory-sample".into())
            .spawn(move || sample_memory(pids));
    }
}

fn probe_renderer(id: u64, probe: u64, core: &ICoreWebView2) {
    let handler = ExecuteScriptCompletedHandler::create(Box::new(move |result, value| {
        answer(id, probe, result.is_ok() && value == "true");
        Ok(())
    }));
    let result = unsafe {
        core.ExecuteScript(
            w!("document.readyState === 'complete' && document.getElementById('root') !== null"),
            &handler,
        )
    };
    if result.is_err() {
        answer(id, probe, false);
    }
}

fn answer(id: u64, probe: u64, healthy: bool) {
    WINDOWS.with_borrow_mut(|windows| {
        if let Some(window) = windows.get_mut(&id) {
            window.health.answered(probe, healthy, Instant::now());
        }
    });
}

fn browser_processes(cores: Vec<ICoreWebView2>) -> HashMap<u32, Option<i32>> {
    let mut browsers = HashSet::new();
    let mut pids = HashMap::new();
    for core in cores {
        let mut browser_pid = 0;
        if unsafe { core.BrowserProcessId(&mut browser_pid) }.is_err()
            || browser_pid == 0
            || !browsers.insert(browser_pid)
        {
            continue;
        }
        pids.entry(browser_pid).or_insert(None);
        let Ok(processes) = (|| unsafe {
            core.cast::<ICoreWebView2_2>()?
                .Environment()?
                .cast::<ICoreWebView2Environment8>()?
                .GetProcessInfos()
        })() else {
            continue;
        };
        let mut count = 0;
        if unsafe { processes.Count(&mut count) }.is_err() {
            continue;
        }
        for index in 0..count {
            let Ok(process) = (unsafe { processes.GetValueAtIndex(index) }) else {
                continue;
            };
            let mut pid = 0;
            let mut kind = COREWEBVIEW2_PROCESS_KIND::default();
            if unsafe { process.ProcessId(&mut pid) }.is_ok() && pid > 0 {
                let kind = unsafe { process.Kind(&mut kind) }.ok().map(|_| kind.0);
                pids.insert(pid as u32, kind);
            }
        }
    }
    pids
}

fn sample_memory(pids: HashMap<u32, Option<i32>>) {
    let mut system = PERFORMANCE_INFORMATION::default();
    let size = size_of::<PERFORMANCE_INFORMATION>() as u32;
    let available = unsafe { GetPerformanceInfo(&mut system, size) }
        .ok()
        .map(|_| {
            system
                .CommitLimit
                .saturating_sub(system.CommitTotal)
                .saturating_mul(system.PageSize)
                / MIB
        });
    let mut webview_private_mib: Vec<_> = pids
        .into_iter()
        .filter_map(|(pid, kind)| {
            let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
            let process = unsafe { OwnedHandle::from_raw_handle(raw.0) };
            Some((pid, kind, private_mib(HANDLE(process.as_raw_handle()))?))
        })
        .collect();
    webview_private_mib.sort_unstable_by_key(|&(pid, _, _)| pid);
    tracing::info!(
        vivian_private_mib = ?private_mib(unsafe { GetCurrentProcess() }),
        system_commit_available_mib = ?available,
        ?webview_private_mib,
        "[recovery] 内存采样 (WebView2: PID, 进程类型, 私有提交 MiB)"
    );
}

fn private_mib(process: HANDLE) -> Option<usize> {
    let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let mut memory = PROCESS_MEMORY_COUNTERS_EX {
        cb: size,
        ..Default::default()
    };
    unsafe {
        GetProcessMemoryInfo(
            process,
            (&mut memory as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            size,
        )
    }
    .ok()?;
    Some(memory.PrivateUsage / MIB)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_probe_cannot_certify_a_reloaded_window() {
        let now = Instant::now();
        let mut health = Health::new(now);
        health.set_visibility(true, now, false);
        let old_probe = health.probe;
        health.reloading(now);
        health.answered(old_probe, true, now + LOAD_GRACE);
        assert_eq!(
            health.failure(now + LOAD_GRACE),
            Some(Failure::ProbeTimedOut)
        );
        assert!(health.reloaded);
    }

    #[test]
    fn hidden_windows_and_resume_do_not_trip_probe_timeout() {
        let now = Instant::now();
        let future = now + Duration::from_secs(600);
        let mut health = Health::new(now);
        assert!(health.failure(future).is_none());
        health.failure = Some(Failure::RendererExited);
        assert!(health.failure(future).is_none());
        health.failure = None;
        health.set_visibility(true, future, true);
        assert!(health.failure(future + POLL).is_none());
        health.failure = Some(Failure::BrowserExited);
        health.set_visibility(false, future, false);
        assert_eq!(health.failure(future + POLL), Some(Failure::BrowserExited));
    }
}
