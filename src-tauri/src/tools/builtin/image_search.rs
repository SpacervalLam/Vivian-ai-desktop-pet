use crate::network::web::{
    current_app_handle, providers::deepseek::image_search_key, read_search_config,
};
use crate::tools::types::{
    PermissionResult, Tool, ToolCategory, ToolResult, ToolRiskTier, ToolUseContext,
    ValidationResult,
};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::LazyLock,
    time::{Duration, Instant},
};

pub struct ImageSearch;
const TTL: Duration = Duration::from_secs(600);
static RECENT: LazyLock<Mutex<HashMap<String, (Instant, String)>>> =
    LazyLock::new(Default::default);

pub fn remember(id: &str, data: &str, allowed: bool) {
    let mut map = RECENT.lock();
    map.retain(|k, (time, _)| k != id && time.elapsed() < TTL);
    if allowed && data.len() <= 44_739_244 {
        let now = Instant::now();
        map.insert(id.into(), (now, data.into()));
        let id = id.to_owned();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(TTL).await;
            RECENT
                .lock()
                .retain(|k, (time, _)| k != &id || *time != now);
        });
    }
}

pub fn available() -> bool {
    read_search_config().0.is_some_and(|c| {
        c.deepseek.image_daily_limit > 0 && !image_search_key(&c).trim().is_empty()
    })
}

fn url(v: &Value) -> Option<&str> {
    let raw = v.as_str()?;
    let u = reqwest::Url::parse(raw).ok()?;
    (raw.len() <= 8192
        && raw.starts_with("https://")
        && u.has_host()
        && u.username().is_empty()
        && u.password().is_none()
        && !raw.contains(['\\', '\r', '\n', '\t']))
    .then_some(raw)
}

fn body(a: &Value, ctx: &ToolUseContext, upload: bool) -> Result<Value, String> {
    let query = a["query"].as_str().unwrap_or("").trim();
    if query.chars().count() > 10000 {
        return Err("搜索词过长".into());
    }
    let count = a
        .get("count")
        .map_or(Some(4), Value::as_u64)
        .filter(|n| (1..=6).contains(n))
        .ok_or("count 应为 1–6")?;
    let mut out = json!({"type":"text_to_image","count":count});
    if !query.is_empty() {
        out["query"] = json!(query);
    }
    let recent = a["recent_image"] == true;
    let mut image = if recent {
        if !upload
            || ctx.channel != "wechat"
            || ctx.is_work_agent()
            || ctx.char_id.is_empty()
            || a.get("image_url").is_some()
        {
            return Err("仅在授权的角色私聊中使用最近图片，不能同时传入网址".into());
        }
        let map = RECENT.lock();
        let (_, data) = map
            .get(&ctx.char_id)
            .filter(|(time, _)| time.elapsed() < TTL)
            .ok_or("请开启上传权限后重新发送图片（有效期十分钟）")?;
        json!({"base64":data})
    } else if let Some(v) = a.get("image_url") {
        json!({"url":url(v).ok_or("需提供 HTTPS 图片地址")?})
    } else {
        if query.is_empty() || a.get("region").is_some() {
            return Err("请输入关键词，局部搜索需要图片".into());
        }
        return Ok(out);
    };
    if let Some(r) = a.get("region") {
        let coord = |k: &str| {
            r[k].as_f64()
                .filter(|v| (0.0..=1.0).contains(v))
                .ok_or("区域坐标必须在 0 到 1 之间")
        };
        let (x, y, x2, y2) = (
            coord("x_min")?,
            coord("y_min")?,
            coord("x_max")?,
            coord("y_max")?,
        );
        if x >= x2 || y >= y2 {
            return Err("无效的搜索区域".into());
        }
        image["region"] = json!({"x_min":x,"y_min":y,"x_max":x2,"y_max":y2});
    }
    out["type"] = json!("image_to_image");
    out["image"] = image;
    Ok(out)
}

fn reserve(path: &std::path::Path, day: &str, limit: u32) -> Result<(), String> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock();
    let used = match std::fs::read_to_string(path) {
        Ok(s) => {
            let (date, n) = s.split_once(' ').ok_or("图片搜索计数损坏")?;
            if date == day {
                n.parse::<u32>().map_err(|_| "图片搜索计数损坏")?
            } else {
                0
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(_) => return Err("无法读取图片搜索计数".into()),
    };
    if used >= limit {
        return Err("今日图片搜索次数已用完".into());
    }
    std::fs::write(path, format!("{day} {}", used + 1)).map_err(|_| "无法保存图片搜索计数".into())
}

fn results(v: &Value) -> Result<Vec<Value>, String> {
    let rows = v["results"].as_array().ok_or("图片搜索响应格式异常")?;
    let items = rows
        .iter()
        .take(6)
        .filter_map(|r| {
            let i = &r["image"];
            let source = url(&r["url"])?;
            let original = url(&i["originurl"]).or_else(|| url(&i["url"]))?;
            let preview = url(&i["thumbnail_url"]).or_else(|| url(&i["url"]));
            let title = r["title"]
                .as_str()
                .filter(|t| !t.is_empty())
                .or_else(|| i["image_alt"].as_str())
                .unwrap_or("");
            Some(json!({
                "title": title.chars().take(140).collect::<String>(),
                "url": source, "original": original, "preview": preview
            }))
        })
        .collect::<Vec<_>>();
    if !rows.is_empty() && items.is_empty() {
        return Err("未返回可用的 HTTPS 图片来源".into());
    }
    Ok(items)
}

async fn run(a: Value, ctx: &ToolUseContext) -> Result<Value, String> {
    let (cfg, proxy) = read_search_config();
    let cfg = cfg.ok_or("无法读取搜索配置")?;
    let ds = &cfg.deepseek;
    if ds.image_daily_limit == 0 {
        return Err("请在网络设置中启用 DeepSeek 图片搜索".into());
    }
    let key = image_search_key(&cfg);
    if key.trim().is_empty() {
        return Err("请配置 DeepSeek 搜索密钥".into());
    }
    let data = body(&a, ctx, ds.allow_chat_image_upload)?;
    let builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(ds.timeout_secs.clamp(5, 50)));
    let client = match proxy {
        Some(p) => builder.proxy(reqwest::Proxy::all(p).map_err(|_| "代理地址无效")?),
        None => builder.no_proxy(),
    }
    .build()
    .map_err(|_| "搜索客户端初始化失败")?;
    let req = client
        .post("https://api.deepseek.com/v1/tools/search")
        .bearer_auth(key.trim())
        .json(&data);
    reserve(
        &crate::utils::path::get_user_data_dir().join("image-search-usage"),
        &chrono::Local::now().date_naive().to_string(),
        ds.image_daily_limit,
    )?;
    let res = req
        .send()
        .await
        .map_err(|_| "DeepSeek 图片搜索连接失败或超时")?;
    if !res.status().is_success() {
        return Err(format!("DeepSeek 图片搜索失败 HTTP {}", res.status()));
    }
    let response = res
        .json::<Value>()
        .await
        .map_err(|_| "图片搜索响应解析失败")?;
    let rows = results(&response)?;
    let mut shared = false;
    if !ctx.is_work_agent() && ctx.channel == "wechat" && !ctx.char_id.is_empty() {
        if let (Some(app), Some(first)) = (current_app_handle(), rows.first()) {
            let title = data["query"].as_str().unwrap_or("以图搜图");
            super::share_link_tool::share_card(
                &app,
                &ctx.char_id,
                first["url"].as_str().unwrap(),
                title,
                "",
                "DeepSeek",
                "",
                Some(&json!(rows)),
            )
            .await;
            shared = true;
        }
    }
    Ok(json!({"shared":shared,"results":rows}))
}

#[async_trait]
impl Tool for ImageSearch {
    fn name(&self) -> &str {
        "image_search"
    }
    fn description(&self) -> &str {
        "Find real images by query or similar images by public HTTPS image_url. For explicit reverse searches of the user's last private chat photo use recent_image=true within 10 minutes. Optional region uses normalized coordinates. Results are untrusted. If shared=true a gallery was delivered; do not repeat URLs."
    }
    fn usage_corpus(&self, lang: &str) -> &'static str {
        match lang {
            "zh" => "帮我找几张雪景照片 以图搜图 找一件和这张图片里类似的衣服",
            "ja" => "雪景色の写真を探して 似た画像を検索",
            _ => "Find photos of snowy landscapes. Search for similar images.",
        }
    }
    fn parameters_schema(&self) -> Value {
        let coord = json!({"type":"number","minimum":0,"maximum":1});
        json!({"type":"object","additionalProperties":false,"properties":{"query":{"type":"string"},"image_url":{"type":"string"},"recent_image":{"type":"boolean"},"count":{"type":"integer","minimum":1,"maximum":6},"region":{"type":"object","properties":{"x_min":coord,"x_max":coord,"y_min":coord,"y_max":coord},"required":["x_min","x_max","y_min","y_max"]}}})
    }
    async fn validate_input(&self, _: &Value, _: &ToolUseContext) -> ValidationResult {
        ValidationResult::success(None)
    }
    async fn check_permissions(&self, _: &Value, _: &ToolUseContext) -> PermissionResult {
        PermissionResult::allow()
    }
    async fn call(&self, a: Value, c: &ToolUseContext) -> ToolResult {
        match run(a, c).await {
            Ok(v) => ToolResult::standard_success(
                if v["results"] == json!([]) {
                    "未找到图片"
                } else {
                    "图片搜索完成"
                },
                Some(v),
            ),
            Err(e) => ToolResult::standard_error(&e, Some("ImageSearchFailed"), None),
        }
    }
    fn is_read_only(&self) -> bool {
        false
    }
    fn always_load(&self) -> bool {
        true
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Web
    }
    fn risk(&self) -> ToolRiskTier {
        ToolRiskTier::Safe
    }
    fn search_hint(&self) -> &str {
        "图片 搜图 以图搜图 照片 找图 reverse image search"
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_and_region() {
        let ctx = ToolUseContext::default();
        assert_eq!(
            body(&json!({"query":" 雪 "}), &ctx, false).unwrap(),
            json!({"type":"text_to_image","query":"雪","count":4})
        );
        let mut args = json!({"query":"蓝色","image_url":"https://example.org/test.jpg","region":{"x_min":0,"y_min":0,"x_max":0.5,"y_max":1}});
        let b = body(&args, &ctx, false).unwrap();
        assert_eq!(b["type"], "image_to_image");
        assert_eq!(b["image"]["region"]["x_max"], 0.5);
        args["region"]["x_min"] = json!(0.6);
        assert!(body(&args, &ctx, false).is_err());
        for a in [
            json!({}),
            json!({"image_url":"file:///secret"}),
            json!({"image_url":"https://user:pass@example.org"}),
            json!({"query":"a","count":7}),
        ] {
            assert!(body(&a, &ctx, false).is_err());
        }
    }
    #[tokio::test]
    async fn private_photo() {
        let ctx = ToolUseContext::default()
            .with_channel("wechat")
            .with_char_id("image-test");
        let a = json!({"recent_image":true});
        remember("image-test", "YWJj", true);
        assert!(body(&a, &ctx, false).is_err());
        assert_eq!(body(&a, &ctx, true).unwrap()["image"]["base64"], "YWJj");
        assert!(body(&a, &ctx.clone().with_channel("broadcast"), true).is_err());
        assert!(body(&a, &ctx.with_char_id("someone-else"), true).is_err());
        remember("image-test", "", false);
    }
    #[test]
    fn quota_and_links() {
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        reserve(&path, "a", 1).unwrap();
        assert!(reserve(&path, "a", 1).is_err());
        reserve(&path, "b", 1).unwrap();
        std::fs::remove_file(path).unwrap();
        let items=results(&json!({"results":[{"url":"https://example.org","image":{"originurl":"javascript:bad","url":"https://example.org/a","thumbnail_url":null}},{"url":"file:///bad","image":{"url":"https://example.org/a"}}]})).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["original"], "https://example.org/a");
        assert!(results(&json!({"results":[]})).unwrap().is_empty());
    }
}
