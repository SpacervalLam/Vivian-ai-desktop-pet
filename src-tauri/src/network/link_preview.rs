//! Bounded webpage link-preview metadata fetcher (title, description, OG image, favicon).
//!
//! Fetches public HTTP(S) pages with SSRF guards, extracts OpenGraph / Twitter / standard
//! HTML metadata, and encodes preview image & favicon as `data:` URIs so the strict Tauri
//! CSP (`img-src 'self' ... data: blob:`) can render them safely without weakening policy.
//!
//! Preview requests connect directly using validated DNS results for every hop.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use base64::Engine;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use reqwest::{Client, Url};
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};

const MAX_HTML_BYTES: usize = 512 * 1024;
const MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;
const MAX_ICON_BYTES: usize = 256 * 1024;
const MAX_DNS_BYTES: usize = 16 * 1024;
const MAX_REDIRECTS: usize = 5;
const MAX_TITLE_CHARS: usize = 200;
const MAX_DESC_CHARS: usize = 360;
const MAX_CACHE_ENTRIES: usize = 32;
const MAX_CACHE_BYTES: usize = 16 * 1024 * 1024;
const SUCCESS_TTL: Duration = Duration::from_secs(30 * 60);
const PARTIAL_TTL: Duration = Duration::from_secs(2 * 60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(6);
const TOTAL_BUDGET: Duration = Duration::from_secs(12);
const MEDIA_BUDGET: Duration = Duration::from_secs(4);
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";
const HTML_ACCEPT: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";
const IMAGE_ACCEPT: &str = "image/avif,image/webp,image/png,image/jpeg,image/gif,image/svg+xml,image/*,*/*;q=0.8";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LinkPreview {
    pub url: String,
    pub final_url: String,
    pub domain: String,
    pub site_name: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub image_data_url: Option<String>,
    pub favicon_data_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExtractedMetadata {
    pub site_name: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub image_url: Option<Url>,
    pub icon_urls: Vec<Url>,
}

struct CacheEntry {
    stored_at: Instant,
    ttl: Duration,
    bytes: usize,
    preview: LinkPreview,
}

fn preview_bytes(preview: &LinkPreview) -> usize {
    preview.url.len()
        + preview.final_url.len()
        + preview.domain.len()
        + preview.site_name.as_ref().map_or(0, String::len)
        + preview.title.as_ref().map_or(0, String::len)
        + preview.description.as_ref().map_or(0, String::len)
        + preview.image_data_url.as_ref().map_or(0, String::len)
        + preview.favicon_data_url.as_ref().map_or(0, String::len)
}

pub fn sweep_expired_cache() {
    let mut cache = CACHE.lock();
    cache.retain(|_, entry| entry.stored_at.elapsed() < entry.ttl);
    if cache.is_empty() && cache.capacity() > 16 {
        cache.shrink_to_fit();
    }
}

static CACHE: Lazy<Mutex<HashMap<String, CacheEntry>>> = Lazy::new(|| Mutex::new(HashMap::new()));

pub fn validate_preview_url(raw: &str) -> Result<Url, String> {
    let trimmed = raw.trim();
    let url = Url::parse(trimmed).map_err(|_| "网址无效".to_string())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("仅支持不含账号密码的 HTTP(S) 网址".into());
    }
    if is_disallowed_host(url.host_str().unwrap_or_default()) {
        return Err("仅支持公开网络地址预览".into());
    }
    Ok(url)
}

fn is_disallowed_host(host: &str) -> bool {
    let h = host.trim_end_matches('.').trim_matches(['[', ']']).to_ascii_lowercase();
    if h.is_empty()
        || h == "localhost"
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".internal")
    {
        return true;
    }
    if let Ok(ip) = h.parse::<IpAddr>() {
        return !is_public_ip(ip);
    }
    !h.contains('.')
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_unspecified()
                && !ip.is_multicast()
                && !ip.is_broadcast()
                && !ip.is_documentation()
                && ip.octets()[0] != 0
                && ip.octets()[0] < 240
                && !(ip.octets()[0] == 100 && (64..=127).contains(&ip.octets()[1]))
                && !(ip.octets()[0] == 198 && (18..=19).contains(&ip.octets()[1]))
        }
        IpAddr::V6(ip) => ip
            .to_ipv4_mapped()
            .map(|v| is_public_ip(v.into()))
            .unwrap_or_else(|| {
                (ip.segments()[0] & 0xe000) == 0x2000
                    && !ip.is_loopback()
                    && !ip.is_unspecified()
                    && !ip.is_multicast()
                    && (ip.segments()[0] & 0xfe00) != 0xfc00
                    && (ip.segments()[0] & 0xffc0) != 0xfe80
                    && !(ip.segments()[0] == 0x2001 && ip.segments()[1] == 0xdb8)
            }),
    }
}

pub fn display_domain(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    host.strip_prefix("www.").unwrap_or(&host).to_string()
}

fn root_path(base: &Url, path: &str) -> Url {
    let mut u = base.clone();
    u.set_path(path);
    u.set_query(None);
    u.set_fragment(None);
    u
}

fn clean_text(raw: &str, max_chars: usize) -> Option<String> {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() <= max_chars {
        Some(trimmed.to_string())
    } else {
        let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        Some(out)
    }
}

fn meta_content(document: &Html, selectors: &[&str]) -> Option<String> {
    for sel_str in selectors {
        let Ok(selector) = Selector::parse(sel_str) else { continue };
        for el in document.select(&selector) {
            if let Some(val) = el.value().attr("content").map(str::trim).filter(|s| !s.is_empty()) {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn resolve_http_url(base: &Url, candidate: &str) -> Option<Url> {
    let trimmed = candidate.trim();
    if trimmed.is_empty() || trimmed.starts_with("data:") {
        return None;
    }
    let resolved = if trimmed.starts_with("//") {
        Url::parse(&format!("{}:{trimmed}", base.scheme())).ok()?
    } else {
        base.join(trimmed).ok()?
    };
    if !matches!(resolved.scheme(), "http" | "https")
        || resolved.host_str().is_none()
        || !resolved.username().is_empty()
        || resolved.password().is_some()
        || is_disallowed_host(resolved.host_str().unwrap_or_default())
    {
        return None;
    }
    Some(resolved)
}

pub(crate) fn extract_html_metadata(html: &str, base: &Url) -> ExtractedMetadata {
    let document = Html::parse_document(html);

    let site_name = meta_content(
        &document,
        &[
            "meta[property='og:site_name']",
            "meta[name='application-name']",
        ],
    )
    .and_then(|s| clean_text(&s, 80));

    let title = meta_content(
        &document,
        &[
            "meta[property='og:title']",
            "meta[name='twitter:title']",
            "meta[property='twitter:title']",
        ],
    )
    .or_else(|| {
        Selector::parse("title")
            .ok()
            .and_then(|sel| document.select(&sel).next())
            .map(|el| el.text().collect::<String>())
    })
    .or_else(|| {
        Selector::parse("h1")
            .ok()
            .and_then(|sel| document.select(&sel).next())
            .map(|el| el.text().collect::<String>())
    })
    .and_then(|s| clean_text(&s, MAX_TITLE_CHARS));

    let description = meta_content(
        &document,
        &[
            "meta[property='og:description']",
            "meta[name='twitter:description']",
            "meta[property='twitter:description']",
            "meta[name='description']",
        ],
    )
    .and_then(|s| clean_text(&s, MAX_DESC_CHARS))
    .or_else(|| {
        let sel = Selector::parse("article p, main p, p").ok()?;
        for p in document.select(&sel) {
            let text = p.text().collect::<String>();
            if let Some(cleaned) = clean_text(&text, MAX_DESC_CHARS) {
                if cleaned.chars().count() >= 24 {
                    return Some(cleaned);
                }
            }
        }
        None
    });

    let image_url = meta_content(
        &document,
        &[
            "meta[property='og:image:secure_url']",
            "meta[property='og:image']",
            "meta[name='twitter:image']",
            "meta[property='twitter:image']",
            "meta[name='twitter:image:src']",
        ],
    )
    .or_else(|| {
        Selector::parse("link[rel='image_src']")
            .ok()
            .and_then(|sel| document.select(&sel).next())
            .and_then(|el| el.value().attr("href").map(str::to_string))
    })
    .and_then(|raw| resolve_http_url(base, &raw));

    let mut primary_icons = Vec::new();
    let mut secondary_icons = Vec::new();
    let mut seen_icons = HashSet::new();
    if let Ok(sel) = Selector::parse("link[rel]") {
        for el in document.select(&sel) {
            let rel = el.value().attr("rel").unwrap_or("").to_ascii_lowercase();
            if !rel.contains("icon") {
                continue;
            }
            let Some(href) = el.value().attr("href") else { continue };
            let Some(resolved) = resolve_http_url(base, href) else { continue };
            if !seen_icons.insert(resolved.as_str().to_string()) {
                continue;
            }
            if rel.contains("apple-touch") || rel.contains("mask") {
                secondary_icons.push(resolved);
            } else {
                primary_icons.push(resolved);
            }
        }
    }
    primary_icons.extend(secondary_icons);
    for fallback in ["/favicon.ico", "/favicon.png", "/favicon.svg"] {
        let candidate = root_path(base, fallback);
        if seen_icons.insert(candidate.as_str().to_string()) {
            primary_icons.push(candidate);
        }
    }
    primary_icons.truncate(6);

    ExtractedMetadata {
        site_name,
        title,
        description,
        image_url,
        icon_urls: primary_icons,
    }
}

fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() > 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(&[0, 0, 1, 0]) {
        Some("image/x-icon")
    } else if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if brand == b"avif" || brand == b"avis" {
            Some("image/avif")
        } else {
            None
        }
    } else if looks_like_svg(bytes) {
        Some("image/svg+xml")
    } else {
        None
    }
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]);
    let head = head.trim_start_matches('\u{feff}').trim_start();
    head.starts_with("<svg") || (head.starts_with("<?xml") && head.contains("<svg"))
}

fn to_data_url(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn is_fake_dns_address(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V4(ip) if matches!(ip.octets(), [198, 18 | 19, ..]))
}

// Some VPNs replace system DNS results with addresses in 198.18.0.0/15. Resolve those
// names over HTTPS so preview connections can still be pinned to public addresses.
async fn resolve_fake_dns(host: &str, port: u16, timeout: Duration) -> Result<Vec<SocketAddr>, String> {
    #[derive(Deserialize)]
    struct Answer {
        #[serde(rename = "type")]
        record_type: u16,
        data: String,
    }

    #[derive(Deserialize)]
    struct DnsResponse {
        #[serde(rename = "Answer", default)]
        answers: Vec<Answer>,
    }

    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve("cloudflare-dns.com", SocketAddr::from(([1, 1, 1, 1], 443)))
        .timeout(timeout.min(Duration::from_secs(4)))
        .build()
        .map_err(|e| e.to_string())?;
    let mut url = Url::parse("https://cloudflare-dns.com/dns-query").expect("valid resolver URL");
    url.query_pairs_mut()
        .append_pair("name", host)
        .append_pair("type", "A");
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/dns-json")
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| e.to_string())?;
    let body = read_bounded(response, MAX_DNS_BYTES).await?;
    let result: DnsResponse = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    Ok(result
        .answers
        .into_iter()
        .filter(|answer| answer.record_type == 1)
        .filter_map(|answer| answer.data.parse::<std::net::Ipv4Addr>().ok())
        .map(IpAddr::from)
        .filter(|ip| is_public_ip(*ip))
        .map(|ip| SocketAddr::new(ip, port))
        .collect())
}

async fn send_safe(
    start_url: Url,
    accept: &str,
    deadline: Instant,
) -> Result<(Url, reqwest::Response), String> {
    let mut url = start_url;
    for hop in 0..=MAX_REDIRECTS {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| "请求超时".to_string())?;
        let timeout = remaining.min(REQUEST_TIMEOUT);

        let host = url.host_str().ok_or_else(|| "缺少主机名".to_string())?;
        if is_disallowed_host(host) {
            return Err("仅支持公开网络地址预览".into());
        }

        let mut builder = Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .user_agent(USER_AGENT);

        if let Some(host) = url.domain() {
            let port = url.port_or_known_default().unwrap_or(443);
            let addresses: Vec<_> = tokio::time::timeout(
                Duration::from_secs(4).min(timeout),
                tokio::net::lookup_host((host, port)),
            )
            .await
            .map_err(|_| "DNS 解析超时".to_string())?
            .map_err(|e| format!("DNS 解析失败: {e}"))?
            .collect();
            let addrs = if !addresses.is_empty()
                && addresses.iter().all(|a| is_fake_dns_address(a.ip()))
            {
                resolve_fake_dns(host, port, timeout).await?
            } else {
                addresses.into_iter().filter(|a| is_public_ip(a.ip())).collect()
            };
            if addrs.is_empty() {
                return Err("仅支持公开网络地址预览".into());
            }
            builder = builder.resolve_to_addrs(host, &addrs);
        }

        let client = builder.build().map_err(|e| e.to_string())?;
        let response = client
            .get(url.clone())
            .header(reqwest::header::ACCEPT, accept)
            .header(reqwest::header::ACCEPT_LANGUAGE, "zh-CN,zh;q=0.9,en;q=0.8")
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .send()
            .await
            .map_err(|e| e.to_string())?;

        if !response.status().is_redirection() {
            return Ok((url, response));
        }
        if hop == MAX_REDIRECTS {
            return Err("重定向次数过多".into());
        }
        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| "重定向缺少 Location".to_string())?;
        let next = resolve_http_url(&url, location)
            .ok_or_else(|| "重定向目标无效或不允许访问".to_string())?;
        url = next;
    }
    Err("重定向次数过多".into())
}

async fn read_head(mut response: reqwest::Response, cap: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    while bytes.len() < cap {
        match response.chunk().await.map_err(|e| e.to_string())? {
            Some(chunk) => {
                let take = (cap - bytes.len()).min(chunk.len());
                bytes.extend_from_slice(&chunk[..take]);
            }
            None => break,
        }
    }
    Ok(bytes)
}

async fn read_bounded(mut response: reqwest::Response, cap: usize) -> Result<Vec<u8>, String> {
    if response.content_length().is_some_and(|n| n > cap as u64) {
        return Err("响应体积超过上限".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if bytes.len() + chunk.len() > cap {
            return Err("响应体积超过上限".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn fetch_image_data_url(
    url: Url,
    max_bytes: usize,
    deadline: Instant,
) -> Option<String> {
    let (_, response) = send_safe(url, IMAGE_ACCEPT, deadline).await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let bytes = read_bounded(response, max_bytes).await.ok()?;
    if bytes.is_empty() {
        return None;
    }
    let mime = sniff_image_mime(&bytes)?;
    Some(to_data_url(mime, &bytes))
}

async fn fetch_first_icon(
    candidates: &[Url],
    deadline: Instant,
) -> Option<String> {
    for candidate in candidates {
        if Instant::now() >= deadline {
            break;
        }
        if let Some(icon) = fetch_image_data_url(candidate.clone(), MAX_ICON_BYTES, deadline).await {
            return Some(icon);
        }
    }
    None
}

async fn fetch_metadata(
    url: Url,
    deadline: Instant,
) -> Result<LinkPreview, String> {
    let original = url.to_string();
    let (final_url, response) = send_safe(url, HTML_ACCEPT, deadline).await?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    let domain = display_domain(&final_url);

    // Direct image URL: return the image itself as preview cover.
    if content_type.starts_with("image/") {
        let bytes = read_bounded(response, MAX_IMAGE_BYTES).await?;
        let mime = sniff_image_mime(&bytes).ok_or_else(|| "不可识别的图片".to_string())?;
        let image_data_url = Some(to_data_url(mime, &bytes));
        let title = final_url
            .path_segments()
            .and_then(|mut segs| segs.next_back())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let icon_candidates = vec![root_path(&final_url, "/favicon.ico")];
        let media_deadline = deadline.min(Instant::now() + MEDIA_BUDGET);
        let favicon_data_url = tokio::time::timeout_at(
            media_deadline.into(),
            fetch_first_icon(&icon_candidates, media_deadline),
        )
        .await
        .ok()
        .flatten();
        return Ok(LinkPreview {
            url: original,
            final_url: final_url.to_string(),
            domain,
            site_name: None,
            title,
            description: None,
            image_data_url,
            favicon_data_url,
        });
    }

    let bytes = read_head(response, MAX_HTML_BYTES).await?;
    if let Some(mime) = sniff_image_mime(&bytes) {
        return Ok(LinkPreview {
            url: original,
            final_url: final_url.to_string(),
            domain,
            site_name: None,
            title: None,
            description: None,
            image_data_url: Some(to_data_url(mime, &bytes)),
            favicon_data_url: None,
        });
    }

    let mut detector = chardetng::EncodingDetector::new();
    detector.feed(&bytes, true);
    let (decoded, _, _) = detector.guess(None, true).decode(&bytes);
    let meta = extract_html_metadata(&decoded, &final_url);

    let media_deadline = deadline.min(Instant::now() + MEDIA_BUDGET);
    let image_fut = async {
        match meta.image_url.clone() {
            Some(img_url) => fetch_image_data_url(img_url, MAX_IMAGE_BYTES, media_deadline).await,
            None => None,
        }
    };
    let icon_fut = fetch_first_icon(&meta.icon_urls, media_deadline);
    let (image, icon) = tokio::join!(
        tokio::time::timeout_at(media_deadline.into(), image_fut),
        tokio::time::timeout_at(media_deadline.into(), icon_fut),
    );

    Ok(LinkPreview {
        url: original,
        final_url: final_url.to_string(),
        domain,
        site_name: meta.site_name,
        title: meta.title,
        description: meta.description,
        image_data_url: image.ok().flatten(),
        favicon_data_url: icon.ok().flatten(),
    })
}

pub async fn fetch_link_preview(raw_url: &str) -> Result<LinkPreview, String> {
    let mut url = validate_preview_url(raw_url)?;
    url.set_fragment(None);
    let key = url.as_str().to_string();

    {
        let cache = CACHE.lock();
        if let Some(entry) = cache.get(&key) {
            if entry.stored_at.elapsed() < entry.ttl {
                return Ok(entry.preview.clone());
            }
        }
    }

    let deadline = Instant::now() + TOTAL_BUDGET;
    let (preview, ttl) = match tokio::time::timeout_at(
        deadline.into(),
        fetch_metadata(url.clone(), deadline),
    )
    .await
    {
        Ok(Ok(preview)) => (preview, SUCCESS_TTL),
        _ => (
            LinkPreview {
                url: key.clone(),
                final_url: key.clone(),
                domain: display_domain(&url),
                site_name: None,
                title: None,
                description: None,
                image_data_url: None,
                favicon_data_url: None,
            },
            PARTIAL_TTL,
        ),
    };

    {
        let entry_bytes = preview_bytes(&preview);
        let mut cache = CACHE.lock();
        cache.retain(|_, entry| entry.stored_at.elapsed() < entry.ttl);
        if entry_bytes <= MAX_CACHE_BYTES {
            let mut total_bytes: usize = cache.values().map(|e| e.bytes).sum();
            while cache.len() >= MAX_CACHE_ENTRIES || total_bytes + entry_bytes > MAX_CACHE_BYTES {
                let Some(oldest) = cache
                    .iter()
                    .min_by_key(|(_, entry)| entry.stored_at)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                if let Some(removed) = cache.remove(&oldest) {
                    total_bytes = total_bytes.saturating_sub(removed.bytes);
                }
            }
            cache.insert(
                key,
                CacheEntry {
                    stored_at: Instant::now(),
                    ttl,
                    bytes: entry_bytes,
                    preview: preview.clone(),
                },
            );
        }
    }

    Ok(preview)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_public_http_urls_and_blocks_private_targets() {
        assert!(validate_preview_url("https://claude.com/resources/articles/building-always-on-agents").is_ok());
        assert!(validate_preview_url("http://example.com/path?a=1").is_ok());
        for bad in [
            "file:///C:/Windows/win.ini",
            "javascript:alert(1)",
            "https://user:pass@example.com",
            "http://localhost:3000/secret",
            "http://127.0.0.1:8080/admin",
            "http://192.168.1.1/router",
            "http://10.0.0.1/internal",
            "http://169.254.169.254/latest/meta-data/",
            "http://198.18.0.1/",
            "http://[::1]:8080/",
            "http://service.internal/api",
            "http://service.local./api",
            "http://intranet/api",
        ] {
            assert!(validate_preview_url(bad).is_err(), "should reject {bad}");
        }
    }

    #[test]
    fn extracts_opengraph_title_description_image_and_favicon() {
        let base = Url::parse("https://www.claude.com/resources/articles/building-always-on-agents").unwrap();
        let html = r#"<!doctype html>
        <html>
          <head>
            <title>Fallback Title</title>
            <meta property="og:site_name" content="Claude" />
            <meta property="og:title" content="Building always-on agents" />
            <meta property="og:description" content="Always-on agents run indefinitely, deciding how and when to act across many sessions." />
            <meta property="og:image" content="//cdn.claude.com/og/always-on.png" />
            <link rel="icon" href="/assets/favicon.svg" type="image/svg+xml" />
            <link rel="apple-touch-icon" href="/assets/apple-touch.png" />
          </head>
          <body><h1>Body Heading</h1><p>Body paragraph text.</p></body>
        </html>"#;

        let meta = extract_html_metadata(html, &base);
        assert_eq!(display_domain(&base), "claude.com");
        assert_eq!(meta.site_name.as_deref(), Some("Claude"));
        assert_eq!(meta.title.as_deref(), Some("Building always-on agents"));
        assert_eq!(
            meta.description.as_deref(),
            Some("Always-on agents run indefinitely, deciding how and when to act across many sessions.")
        );
        assert_eq!(
            meta.image_url.as_ref().map(Url::as_str),
            Some("https://cdn.claude.com/og/always-on.png")
        );
        assert_eq!(
            meta.icon_urls.first().map(Url::as_str),
            Some("https://www.claude.com/assets/favicon.svg")
        );
        assert!(meta.icon_urls.iter().any(|u| u.as_str() == "https://www.claude.com/favicon.ico"));
    }

    #[test]
    fn falls_back_to_html_title_and_paragraph_when_og_tags_absent() {
        let base = Url::parse("https://example.org/post").unwrap();
        let html = r#"<html><head><title>  Simple   Article  </title></head>
        <body><main><p>Short</p><p>This is a meaningful introductory paragraph with plenty of characters to serve as summary.</p></main></body></html>"#;
        let meta = extract_html_metadata(html, &base);
        assert_eq!(meta.title.as_deref(), Some("Simple Article"));
        assert_eq!(
            meta.description.as_deref(),
            Some("This is a meaningful introductory paragraph with plenty of characters to serve as summary.")
        );
        assert!(meta.image_url.is_none());
    }

    #[test]
    fn sniffs_common_image_formats() {
        assert_eq!(sniff_image_mime(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(sniff_image_mime(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(sniff_image_mime(b"RIFF\x00\x00\x00\x00WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_image_mime(b"<svg xmlns='http://www.w3.org/2000/svg'></svg>"), Some("image/svg+xml"));
        assert_eq!(sniff_image_mime(b"\x00\x00\x00\x20ftypavif\x00\x00"), Some("image/avif"));
        assert_eq!(sniff_image_mime(b"<html>not an image</html>"), None);
    }
}
