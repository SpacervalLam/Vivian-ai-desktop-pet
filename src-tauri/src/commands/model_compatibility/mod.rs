//! Settings-only entrypoints. Keep probe configuration in memory, and never
//! return routes, credentials, raw error bodies, or sample tool output to the UI.
mod updates;

use super::{app_update, config::LlmRouteTestParams};
use crate::providers::{
    compatibility::{self, Features, Profile, Target},
    factory::{create_probe_provider, ClientCache},
};
use crate::state::AppState;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tauri::{State, WebviewWindow};
use tokio::sync::Mutex;

static PROBE: Mutex<()> = Mutex::const_new(());

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Inspect,
    Probe,
    Forget,
    Override,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    profile: Profile,
    findings: Vec<compatibility::probe::Finding>,
    can_probe: bool,
}

#[tauri::command]
pub async fn model_compatibility(
    window: WebviewWindow,
    state: State<'_, Arc<AppState>>,
    params: LlmRouteTestParams,
    action: Action,
    overrides: Option<Features>,
) -> Result<Report, String> {
    app_update::require_settings(&window)?;
    let route = params.into_probe_route();
    if route.provider_type == "jev" {
        return Err("probeUnavailable".into());
    }
    let config = state.config.read().get_all();
    let provider = create_probe_provider(&route, &config, &ClientCache::default())
        .map_err(|_| "invalidRoute")?;
    let target = Target::provider(provider.as_ref());
    // A full replacement body can override the synthetic prompt and finite output
    // limit. Never use one for the automated suite.
    let can_probe = target.stateless()
        && !route
            .reasoning_overrides
            .as_ref()
            .is_some_and(crate::providers::request_body::is_full);
    let mut findings = Vec::new();
    match action {
        Action::Inspect => {}
        Action::Probe => {
            if !can_probe {
                return Err("probeUnavailable".into());
            }
            let _guard = PROBE.try_lock().map_err(|_| "busy")?;
            findings = Box::pin(compatibility::probe::run(provider.as_ref())).await?;
        }
        Action::Forget => compatibility::forget(&target)?,
        Action::Override => {
            compatibility::set_overrides(&target, overrides.ok_or("missingOverrides")?)?
        }
    }
    Ok(Report {
        profile: target.profile(),
        findings,
        can_probe,
    })
}

#[tauri::command]
pub async fn compatibility_updates(
    window: WebviewWindow,
    action: updates::Action,
) -> Result<updates::Status, String> {
    app_update::require_settings(&window)?;
    updates::run(action).await.map_err(|error| {
        tracing::warn!(%error, "Compatibility rules unchanged");
        "updateFailed".to_string()
    })
}

pub fn start() {
    updates::start();
}
