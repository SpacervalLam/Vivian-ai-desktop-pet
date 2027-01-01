//! Platform-independent desktop operation settings and coordinate contract.
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopConfig {
    pub co_drive: bool,
    pub user_idle_ms: u64,
    pub max_yield_wait_ms: u64,
    pub operation_timeout_ms: u64,
}
impl Default for DesktopConfig {
    fn default() -> Self {
        Self { co_drive: true, user_idle_ms: 750, max_yield_wait_ms: 15_000, operation_timeout_ms: 15_000 }
    }
}
impl DesktopConfig {
    pub fn bounded(&self) -> Self {
        Self {
            co_drive: self.co_drive,
            user_idle_ms: self.user_idle_ms.clamp(250, 5_000),
            max_yield_wait_ms: self.max_yield_wait_ms.clamp(1_000, 30_000),
            operation_timeout_ms: self.operation_timeout_ms.clamp(1_000, 30_000),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ScreenBounds {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}
impl ScreenBounds {
    pub fn contains(&self, x: i64, y: i64) -> bool {
        self.width > 0 && self.height > 0
            && x >= self.left as i64 && y >= self.top as i64
            && x < self.left as i64 + self.width as i64
            && y < self.top as i64 + self.height as i64
    }
}

pub fn settings_schema() -> serde_json::Value {
    let defaults = DesktopConfig::default();
    serde_json::json!([
        {"key":"tools.desktop.co_drive","type":"boolean","default":defaults.co_drive,
         "title":{"zh":"桌面共驾（仅后台操作）","en":"Co-drive (background only)","ja":"共同操作（バックグラウンドのみ）"},
         "help":{"zh":"保留你的鼠标和键盘。可操作非活动窗口的控件，或在兼容画布上单击、按一次方向键、WASD 或空格。不支持时停止，不自动切到前台。应用自身仍可能弹窗或激活。","en":"Keep your pointer and keyboard. Use UI Automation or a canvas click or single key on compatible inactive windows. No foreground fallback. Apps may still activate themselves.","ja":"マウスとキーボードはユーザーが操作します。対応するコントロールと描画領域のみ操作し、前面操作に切り替えません。アプリ自体が前面に出る場合があります。"}},
        {"key":"tools.desktop.user_idle_ms","type":"integer","min":250,"max":5000,"step":50,"default":defaults.user_idle_ms,
         "title":{"zh":"操作前空闲时间（毫秒）","en":"Idle time before input (ms)","ja":"入力前のアイドル時間（ミリ秒）"}},
        {"key":"tools.desktop.max_yield_wait_ms","type":"integer","min":1000,"max":30000,"step":500,"default":defaults.max_yield_wait_ms,
         "title":{"zh":"等待用户操作结束（毫秒）","en":"Maximum wait for user input (ms)","ja":"ユーザー操作の最大待機時間（ミリ秒）"}},
        {"key":"tools.desktop.operation_timeout_ms","type":"integer","min":1000,"max":30000,"step":500,"default":defaults.operation_timeout_ms,
         "title":{"zh":"电脑操作超时（毫秒）","en":"Desktop operation timeout (ms)","ja":"デスクトップ操作のタイムアウト（ミリ秒）"}}
    ])
}

#[derive(Debug, Serialize)]
pub struct ObservationReceipt {
    pub success: bool,
    pub data: Option<serde_json::Value>,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct OperationReceipt {
    pub operation_completed: bool,
    pub goal_verified: bool,
    pub action_result: Option<serde_json::Value>,
    pub observation: Option<ObservationReceipt>,
}

/// Input executes once. Observation failures preserve its outcome and never replay input.
pub async fn run_observed_operation<I,O>(input:I,observation:O,observe_after:bool) -> Result<OperationReceipt,String>
where I: std::future::Future<Output=Result<Option<serde_json::Value>,String>>,
      O: std::future::Future<Output=Result<Option<serde_json::Value>,String>> {
    let action_result=input.await?;
    let observation=if observe_after {
        Some(match observation.await {
            Ok(data)=>ObservationReceipt {success:true,data,error:None},
            Err(error)=>ObservationReceipt {success:false,data:None,error:Some(error)},
        })
    } else {None};
    Ok(OperationReceipt {operation_completed:true,goal_verified:false,action_result,observation})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn observation_failure_preserves_input_and_never_replays_it() {
        let events=std::sync::Mutex::new(Vec::new());
        let receipt=run_observed_operation(
            async {events.lock().unwrap().push("input");Ok(Some(serde_json::json!({"sent":true})))},
            async {events.lock().unwrap().push("observe");Err("vision unavailable".into())},true).await.unwrap();
        assert_eq!(*events.lock().unwrap(),vec!["input","observe"]);
        assert!(receipt.operation_completed);
        assert!(!receipt.goal_verified);
        assert!(!receipt.observation.unwrap().success);
    }
    #[tokio::test]
    async fn failed_input_stops_before_observation_and_disabled_observation_is_not_run() {
        let failed=run_observed_operation(async {Err("input timeout".into())},async {panic!("must not observe failed input")},true).await;
        assert!(failed.is_err());
        let receipt=run_observed_operation(async {Ok(None)},async {panic!("observation disabled")},false).await.unwrap();
        assert!(receipt.observation.is_none());
        assert!(!receipt.goal_verified);
    }
    #[test]
    fn negative_monitor_coordinates_and_edges() {
        let bounds = ScreenBounds {left:-1920,top:-200,width:3840,height:1280};
        assert!(bounds.contains(-1920,-200));
        assert!(bounds.contains(1919,1079));
        assert!(!bounds.contains(1920,0));
        assert!(!bounds.contains(-1921,0));
        assert!(!bounds.contains(i64::MAX,0));
        assert!(!ScreenBounds { width:0,..bounds }.contains(0,0));
    }
    #[test]
    fn legacy_defaults_and_bounded_operator_settings() {
        let config: DesktopConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(config.user_idle_ms,DesktopConfig::default().user_idle_ms);
        assert!(config.co_drive);
        let bounded=DesktopConfig {co_drive:false,user_idle_ms:0,max_yield_wait_ms:u64::MAX,operation_timeout_ms:0}.bounded();
        assert!(!bounded.co_drive);
        assert_eq!((bounded.user_idle_ms,bounded.max_yield_wait_ms,bounded.operation_timeout_ms),(250,30000,1000));
    }
}

pub const VERIFY_PROPERTIES: &[&str] = &[
    "window_title", "name", "value", "enabled", "focused",
    "toggle_state", "selected", "expansion_state", "read_only",
];

/// Use the same typed conditions for action receipts and local plan checks.
pub fn validate_condition(
    property: &str,
    automation_id: Option<&str>,
    expected: &serde_json::Value,
    contains: bool,
) -> Result<(), String> {
    if property != "window_title" && automation_id.is_none_or(|s| s.trim().is_empty()) {
        return Err("Control verification requires automation_id".into());
    }
    let valid = match property {
        "window_title" | "name" | "value" => expected.as_str()
            .is_some_and(|s| !contains || !s.trim().is_empty()),
        "enabled" | "focused" | "selected" | "read_only" => !contains && expected.is_boolean(),
        "toggle_state" => !contains && matches!(expected.as_str(), Some("on" | "off" | "mixed")),
        "expansion_state" => !contains && matches!(expected.as_str(),
            Some("collapsed" | "expanded" | "partial" | "leaf")),
        _ => false,
    };
    if !valid {
        return Err(format!("Invalid property, expected value or contains for {property}"));
    }
    Ok(())
}

pub fn verify_observation(observation:&serde_json::Value,verify:&serde_json::Value)->serde_json::Value{
    let property=verify["property"].as_str().unwrap_or("");
    if let Err(reason) = validate_condition(
        property, verify["automation_id"].as_str(), &verify["expected"], verify["contains"] == true,
    ) {
        return json!({"passed":false, "reason":reason});
    }
    let actual=if property=="window_title"{observation["window"].get("title").cloned()}else{
        let matches=observation["accessibility"]["elements"].as_array().map(|items|items.iter().filter(|item|item["automation_id"]==verify["automation_id"]).collect::<Vec<_>>()).unwrap_or_default();
        if matches.len()!=1{return json!({"passed":false,"reason":"Expected exactly one control with that automation_id","matches":matches.len()});}
        if matches[0]["password"]==true{return json!({"passed":false,"reason":"Password values are not read or verified"});}
        matches[0].get(property).filter(|v|!v.is_null()).cloned()
    };
    let passed=actual.as_ref().is_some_and(|actual|if verify["contains"]==true{actual.as_str().zip(verify["expected"].as_str()).is_some_and(|(a,b)|a.contains(b))}else{actual==&verify["expected"]});
    json!({"passed":passed,"property":property,"actual":actual,"expected":verify["expected"],"scope":"requested_postcondition_only"})
}
#[cfg(test)] mod verification_tests{
    use super::*;
    use serde_json::json;
    #[test]fn verification_rejects_missing_ambiguous_and_password_values(){
        let verify=json!({"property":"value","automation_id":"query","expected":"hello"});
        assert_eq!(verify_observation(&json!({}),&verify)["passed"],false);
        let control=json!({"automation_id":"query","value":"hello","password":false});
        assert_eq!(verify_observation(&json!({"accessibility":{"elements":[control.clone()]}}),&verify)["passed"],true);
        assert_eq!(verify_observation(&json!({"accessibility":{"elements":[control.clone(),control]}}),&verify)["passed"],false);
        assert_eq!(verify_observation(&json!({"accessibility":{"elements":[{"automation_id":"query","value":"hello","password":true}]}}),&verify)["passed"],false);
    }
}
