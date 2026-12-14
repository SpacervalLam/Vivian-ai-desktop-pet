use tauri::{plugin::TauriPlugin, AppHandle, Wry};

#[cfg(windows)]
mod supervisor;
#[cfg(windows)]
mod webview;

#[cfg(windows)]
pub use supervisor::run_supervisor;

pub(crate) fn plugin() -> TauriPlugin<Wry> {
    let builder = tauri::plugin::Builder::new("vivian-recovery");
    #[cfg(windows)]
    let builder = builder
        .setup(|app, _| {
            supervisor::bind(app);
            webview::start(app);
            Ok(())
        })
        .on_webview_ready(webview::register);
    builder.build()
}

pub(crate) fn start_process_monitor() {
    #[cfg(windows)]
    supervisor::start();
}

pub(crate) fn stop() {
    #[cfg(windows)]
    supervisor::stop();
}

pub(crate) fn on_exit_requested(_code: Option<i32>) {
    #[cfg(windows)]
    supervisor::on_exit_requested(_code);
}

pub(crate) fn window_destroyed(_label: &str) {
    #[cfg(windows)]
    webview::window_destroyed(_label);
}

pub(crate) fn restart(app: &AppHandle) {
    #[cfg(windows)]
    if supervisor::request_restart(app, false) {
        return;
    }
    app.request_restart();
}

#[cfg(windows)]
fn recover(app: &AppHandle) {
    if !supervisor::request_restart(app, true) {
        tracing::error!("[recovery] 看门狗不可用，退出已失效的实例");
        app.exit(supervisor::RECOVER_EXIT);
    }
}
