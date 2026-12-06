use std::{
    fs::OpenOptions,
    io::{self, Read, Write},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
        mpsc, Arc, OnceLock,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use tauri::AppHandle;
use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{FILETIME, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
                TH32CS_SNAPPROCESS,
            },
            Threading::{
                GetCurrentProcess, GetExitCodeProcess, GetProcessTimes, OpenProcess,
                TerminateProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
            },
        },
        UI::WindowsAndMessaging::{
            GetSystemMetrics, MessageBoxW, MB_ICONERROR, MB_OK, SM_SHUTTINGDOWN,
        },
    },
};

const MODE: &str = "--vivian-recovery-supervisor";
const HISTORY_ENV: &str = "VIVIAN_RECOVERY_HISTORY";
const PLANNED_EXIT: i32 = 29;
pub(super) const RECOVER_EXIT: i32 = 30;
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(30);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(90);
const EXIT_GRACE: Duration = Duration::from_secs(5);
const RESTART_WINDOW_SECS: u64 = 300;
const RESTART_LIMIT: usize = 2;

const RUNNING: u8 = b'H';
const ARMED: u8 = b'B';
const STOP: u8 = b'S';
const PLANNED: u8 = b'P';
const RECOVER: u8 = b'R';
const ACK: u8 = b'A';
const QUIT_REQUEST: u8 = b'Q';

static INTENT: AtomicU8 = AtomicU8::new(RUNNING);
static READY: AtomicBool = AtomicBool::new(false);
static APP: OnceLock<AppHandle> = OnceLock::new();

pub(super) fn bind(app: &AppHandle) {
    let _ = APP.set(app.clone());
}

pub(super) fn start() {
    if let Err(error) = launch() {
        tracing::warn!("[recovery] 启动进程看门狗失败: {error}");
    }
}

fn launch() -> anyhow::Result<()> {
    let started = process_creation_time(unsafe { GetCurrentProcess() })?;
    let log = crate::utils::path::get_user_data_dir()
        .join("logs")
        .join("recovery.log");
    let mut child = Command::new(std::env::current_exe()?)
        .arg(MODE)
        .arg(std::process::id().to_string())
        .arg(started.to_string())
        .arg(log)
        .args(std::env::args_os().skip(1))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child.stdin.take().expect("piped supervisor stdin");
    let mut output = child.stdout.take().expect("piped supervisor stdout");
    thread::Builder::new()
        .name("vivian-recovery-control".into())
        .spawn(move || {
            let mut message = [0];
            if output.read_exact(&mut message).is_ok() && message[0] == ACK {
                READY.store(true, Ordering::Release);
                tracing::info!("[recovery] 进程看门狗已就绪");
                if output.read_exact(&mut message).is_ok()
                    && message[0] == QUIT_REQUEST
                    && INTENT
                        .compare_exchange(RUNNING, RECOVER, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                {
                    tracing::error!("[recovery] 看门狗请求退出无响应的实例");
                    if let Some(app) = APP.get() {
                        app.exit(RECOVER_EXIT);
                    }
                    return;
                }
            }
            READY.store(false, Ordering::Release);
        })?;
    thread::Builder::new()
        .name("vivian-recovery-heartbeat".into())
        .spawn(move || {
            let pending = Arc::new(AtomicBool::new(false));
            let beats = Arc::new(AtomicUsize::new(0));
            let mut sent_beat = 0;
            let mut sent_intent = RUNNING;
            let mut armed = false;
            loop {
                let intent = INTENT.load(Ordering::Acquire);
                if intent != sent_intent {
                    if input.write_all(&[intent]).is_err() {
                        break;
                    }
                    sent_intent = intent;
                }
                if intent == RUNNING {
                    let beat = beats.load(Ordering::Acquire);
                    if beat != sent_beat {
                        if input.write_all(&[RUNNING]).is_err() {
                            break;
                        }
                        sent_beat = beat;
                    }
                    if let Some(app) = APP.get() {
                        if !armed {
                            if input.write_all(&[ARMED]).is_err() {
                                break;
                            }
                            armed = true;
                        }
                        if pending.swap(true, Ordering::AcqRel) {
                            thread::sleep(Duration::from_millis(500));
                            continue;
                        }
                        let completed = Arc::clone(&pending);
                        let beats = Arc::clone(&beats);
                        if app
                            .run_on_main_thread(move || {
                                beats.fetch_add(1, Ordering::Release);
                                completed.store(false, Ordering::Release);
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                }
                thread::sleep(Duration::from_millis(500));
            }
            READY.store(false, Ordering::Release);
        })?;
    Ok(())
}

pub(super) fn stop() {
    INTENT.store(STOP, Ordering::Release);
}

pub(super) fn on_exit_requested(code: Option<i32>) {
    match code {
        Some(RECOVER_EXIT | PLANNED_EXIT) => {}
        _ => stop(),
    }
}

pub(super) fn request_restart(app: &AppHandle, recovery: bool) -> bool {
    if INTENT.load(Ordering::Acquire) != RUNNING {
        return true;
    }
    if !READY.load(Ordering::Acquire) {
        return false;
    }
    let (intent, code) = if recovery {
        (RECOVER, RECOVER_EXIT)
    } else {
        (PLANNED, PLANNED_EXIT)
    };
    if INTENT
        .compare_exchange(RUNNING, intent, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        app.exit(code);
    }
    true
}

pub fn run_supervisor() -> bool {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(MODE)) {
        return false;
    }
    let pid = args.next().and_then(|value| value.to_str()?.parse().ok());
    let started = args.next().and_then(|value| value.to_str()?.parse().ok());
    let log = args.next().map(PathBuf::from);
    if let (Some(pid), Some(started), Some(log)) = (pid, started, log) {
        if let Err(error) = supervise(pid, started, &log, args) {
            record(&log, &format!("看门狗停止: {error:#}"));
        }
    }
    true
}

fn supervise(
    pid: u32,
    started: u64,
    log: &Path,
    args: impl Iterator<Item = std::ffi::OsString>,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        parent_pid(std::process::id())? == pid,
        "看门狗未由指定的主进程启动"
    );
    let rights = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE;
    let raw = unsafe { OpenProcess(rights, false, pid)? };
    let process = unsafe { OwnedHandle::from_raw_handle(raw.0) };
    let handle = HANDLE(process.as_raw_handle());
    anyhow::ensure!(process_creation_time(handle)? == started, "进程身份已变化");

    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("vivian-recovery-commands".into())
        .spawn(move || {
            let mut input = io::stdin().lock();
            let mut message = [0];
            while input.read_exact(&mut message).is_ok() {
                if sender.send(message[0]).is_err() {
                    break;
                }
            }
        })?;
    send(ACK)?;

    let now = Instant::now();
    let mut monitor = Monitor::new(now);
    let status = loop {
        let wait = unsafe { WaitForSingleObject(handle, 500) };
        let now = Instant::now();
        for message in receiver.try_iter() {
            monitor.update(message, now);
        }
        if wait == WAIT_OBJECT_0 {
            break exit_code(handle)?;
        }
        anyhow::ensure!(wait == WAIT_TIMEOUT, "无法等待 Vivian 主进程");
        if shutting_down() {
            return Ok(());
        }
        match monitor.poll(now) {
            Action::Wait => {}
            Action::RequestExit => {
                record(
                    log,
                    &format!("主进程 {pid} 的 Windows 事件循环无响应，请求退出"),
                );
                let _ = send(QUIT_REQUEST);
            }
            Action::Terminate => {
                record(log, &format!("主进程 {pid} 退出超时，强制结束"));
                let result = unsafe { TerminateProcess(handle, RECOVER_EXIT as u32) };
                if unsafe { WaitForSingleObject(handle, 5000) } != WAIT_OBJECT_0 {
                    result?;
                    anyhow::bail!("等待旧进程退出超时");
                }
                break exit_code(handle)?;
            }
        }
    };

    // The process handle is signaled before a replacement can contend for its data or mutex.
    let Some(planned) = restart_kind(monitor.intent, status) else {
        return Ok(());
    };
    if shutting_down() {
        return Ok(());
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let history = std::env::var(HISTORY_ENV).unwrap_or_default();
    let Some(history) = restart_history(&history, now, planned) else {
        record(log, "5 分钟内已自动重启 2 次，停止恢复");
        notify("Vivian 连续异常，已停止自动重启。可以从开始菜单重新打开。");
        return Ok(());
    };
    record(
        log,
        &format!("旧进程 {pid} 已退出 (0x{status:08X})，启动新实例"),
    );
    if let Err(error) = Command::new(std::env::current_exe()?)
        .args(args)
        .env(HISTORY_ENV, history)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        notify("Vivian 已退出，自动启动失败。请从开始菜单重新打开。");
        return Err(error.into());
    }
    Ok(())
}

fn send(message: u8) -> io::Result<()> {
    let mut output = io::stdout().lock();
    output.write_all(&[message])?;
    output.flush()
}

fn shutting_down() -> bool {
    unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) != 0 }
}

fn process_creation_time(process: HANDLE) -> windows::core::Result<u64> {
    let mut created = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe { GetProcessTimes(process, &mut created, &mut exit, &mut kernel, &mut user)? };
    Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

fn parent_pid(pid: u32) -> anyhow::Result<u32> {
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)? };
    let snapshot = unsafe { OwnedHandle::from_raw_handle(raw.0) };
    let handle = HANDLE(snapshot.as_raw_handle());
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    unsafe { Process32FirstW(handle, &mut entry)? };
    loop {
        if entry.th32ProcessID == pid {
            return Ok(entry.th32ParentProcessID);
        }
        unsafe { Process32NextW(handle, &mut entry)? };
    }
}

fn exit_code(process: HANDLE) -> windows::core::Result<u32> {
    let mut status = 0;
    unsafe { GetExitCodeProcess(process, &mut status)? };
    Ok(status)
}

fn record(log: &Path, message: &str) {
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log) {
        let _ = writeln!(
            file,
            "{} [recovery] {message}",
            chrono::Local::now().to_rfc3339()
        );
    }
}

fn notify(message: &str) {
    let message: Vec<_> = message.encode_utf16().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(message.as_ptr()),
            windows::core::w!("Vivian"),
            MB_OK | MB_ICONERROR,
        )
    };
}

fn restart_kind(intent: u8, status: u32) -> Option<bool> {
    if intent == STOP || matches!(status, 0 | 1 | 0xC000013A | 0x40010004) {
        return None;
    }
    if intent == PLANNED || status == PLANNED_EXIT as u32 {
        return Some(true);
    }
    // Clean/explicit external exits (including installer termination) remain stopped.
    // Panic and fatal Windows exception statuses can be distinguished from those exits.
    (intent == RECOVER
        || status == RECOVER_EXIT as u32
        || matches!(status, 3 | 101 | 0x80000003)
        || (status >> 30) == 3)
        .then_some(false)
}

fn restart_history(history: &str, now: u64, planned: bool) -> Option<String> {
    let mut recent: Vec<_> = history
        .split(',')
        .filter_map(|value| value.parse::<u64>().ok())
        .filter(|time| time.saturating_add(RESTART_WINDOW_SECS) > now)
        .collect();
    if !planned {
        if recent.len() >= RESTART_LIMIT {
            return None;
        }
        recent.push(now);
    }
    Some(
        recent
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(","),
    )
}

#[derive(Debug, PartialEq)]
enum Action {
    Wait,
    RequestExit,
    Terminate,
}

struct Monitor {
    intent: u8,
    last_poll: Instant,
    last_heartbeat: Instant,
    armed: bool,
    received_heartbeat: bool,
    exit_since: Option<Instant>,
}

impl Monitor {
    fn new(now: Instant) -> Self {
        Self {
            intent: RUNNING,
            last_poll: now,
            last_heartbeat: now,
            armed: false,
            received_heartbeat: false,
            exit_since: None,
        }
    }

    fn update(&mut self, message: u8, now: Instant) {
        match message {
            ARMED if !self.armed => {
                self.last_heartbeat = now;
                self.armed = true;
            }
            RUNNING => {
                self.last_heartbeat = now;
                self.armed = true;
                self.received_heartbeat = true;
            }
            STOP | PLANNED | RECOVER if self.intent != STOP => {
                self.intent = message;
                self.exit_since.get_or_insert(now);
            }
            _ => {}
        }
    }

    fn poll(&mut self, now: Instant) -> Action {
        if now.duration_since(self.last_poll) > EXIT_GRACE {
            // Suspension or a stalled machine can delay both sides of the pipe.
            self.last_heartbeat = now;
            if self.exit_since.is_some() {
                self.exit_since = Some(now);
            }
        }
        self.last_poll = now;
        if let Some(exit_since) = self.exit_since {
            return if now.duration_since(exit_since) >= EXIT_GRACE {
                Action::Terminate
            } else {
                Action::Wait
            };
        }
        let timeout = if self.received_heartbeat {
            HEARTBEAT_TIMEOUT
        } else {
            STARTUP_TIMEOUT
        };
        if self.armed && now.duration_since(self.last_heartbeat) >= timeout {
            self.intent = RECOVER;
            self.exit_since = Some(now);
            return Action::RequestExit;
        }
        Action::Wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hangs_request_shutdown_then_terminate_and_relaunch() {
        let now = Instant::now();
        let mut monitor = Monitor::new(now);
        monitor.update(RUNNING, now);
        for second in 1..30 {
            assert_eq!(
                monitor.poll(now + Duration::from_secs(second)),
                Action::Wait
            );
        }
        assert_eq!(monitor.poll(now + HEARTBEAT_TIMEOUT), Action::RequestExit);
        assert_eq!(
            monitor.poll(now + HEARTBEAT_TIMEOUT + EXIT_GRACE),
            Action::Terminate
        );
        assert_eq!(
            restart_kind(monitor.intent, RECOVER_EXIT as u32),
            Some(false)
        );
    }

    #[test]
    fn resume_gives_the_ui_time_to_respond_and_explicit_exit_never_relaunches() {
        let now = Instant::now();
        let mut monitor = Monitor::new(now);
        monitor.update(RUNNING, now);
        let resume = now + Duration::from_secs(600);
        assert_eq!(monitor.poll(resume), Action::Wait);
        monitor.update(STOP, resume);
        assert_eq!(monitor.poll(resume + EXIT_GRACE), Action::Terminate);
        assert_eq!(restart_kind(monitor.intent, RECOVER_EXIT as u32), None);
    }

    #[test]
    fn clean_and_planned_exit_and_restart_budget_are_distinct() {
        assert_eq!(restart_kind(RUNNING, 0), None);
        assert_eq!(restart_kind(RUNNING, 1), None);
        assert_eq!(restart_kind(RUNNING, 0xC0000005), Some(false));
        assert_eq!(restart_kind(RUNNING, PLANNED_EXIT as u32), Some(true));
        assert_eq!(restart_history("701,950", 1000, false), None);
        assert_eq!(
            restart_history("701,950", 1000, true).as_deref(),
            Some("701,950")
        );
        assert_eq!(
            restart_history("700,950", 1000, false).as_deref(),
            Some("950,1000")
        );
    }
}
