//! Read only this foreground revision's immutable delivery. Never open a path from a model.
use super::{
    work_artifacts::{self, Delivery},
    work_contract::{TaskResult, TaskStatus},
};
use crate::types::response::MessageImage;
use base64::Engine;
use quick_xml::{events::Event, Reader};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const MAX_FILES: usize = 12;
const MAX_IMAGES: usize = 4;
const MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;
const MAX_XML: u64 = 8 * 1024 * 1024;

fn document_extension(name: &str) -> Option<String> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    matches!(ext.as_str(), "pptx" | "docx" | "xlsx" | "pdf").then_some(ext)
}

pub(super) struct Document {
    pub name: String,
    ext: String,
    dir: tempfile::TempDir,
    pub digest: String,
    pub total: Option<usize>,
    pub next: usize,
}

pub(super) struct Batch {
    pub total: usize,
    pub first: usize,
    pub images: Vec<MessageImage>,
}

impl Document {
    fn new(name: &str, ext: &str, bytes: &[u8]) -> Result<Self, &'static str> {
        let dir = tempfile::tempdir().map_err(|_| "无法创建预览目录")?;
        std::fs::write(dir.path().join(format!("input.{ext}")), bytes)
            .map_err(|_| "无法写入快照")?;
        std::fs::write(
            dir.path().join("render.py"),
            include_bytes!("render_pages.py"),
        )
        .map_err(|_| "无法初始化渲染器")?;
        Ok(Self {
            name: sample(name, 120),
            ext: ext.into(),
            dir,
            digest: format!("{:x}", Sha256::digest(bytes))[..16].into(),
            total: None,
            next: 1,
        })
    }

    // One private directory per immutable file. Keep only the current batch of JPEGs.
    pub fn render(&mut self) -> Result<Batch, &'static str> {
        let deadline = Instant::now() + Duration::from_secs(28);
        let dir = self.dir.path();
        let ext = self.ext.as_str();
        let first = self.next;
        let limit = MAX_IMAGES;
        for i in 0..limit {
            let path = dir.join(format!("page{i}.jpg"));
            if path.exists() {
                std::fs::remove_file(path).map_err(|_| "无法清理上一批预览")?;
            }
        }
        let mut cmd = Command::new(if cfg!(windows) {
            "python.exe"
        } else {
            "python3"
        });
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let mut child = cmd
            .current_dir(dir)
            .args(["-I", "-B", "render.py", ext])
            .arg(limit.to_string())
            .arg(first.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "找不到 Python 渲染环境")?;
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(_)) => return Err("无法渲染，请检查文档安全限制及 Office、PyMuPDF 等依赖"),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(80))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("渲染超时或进程异常");
                }
            }
        }
        let manifest = std::fs::read(dir.join("pages.json")).map_err(|_| "缺少页码")?;
        let (total, indexes): (usize, Vec<usize>) =
            serde_json::from_slice(&manifest).map_err(|_| "页码无效")?;
        if first > total
            || total > 2000
            || self.total.is_some_and(|known| known != total)
            || !indexes
                .iter()
                .copied()
                .eq(first..=(first + limit - 1).min(total))
        {
            return Err("页码不完整");
        }
        let mut images = Vec::new();
        for i in 0..indexes.len() {
            let mut jpeg = Vec::new();
            std::fs::File::open(dir.join(format!("page{i}.jpg")))
                .and_then(|f| f.take(MAX_IMAGE_BYTES as u64 + 1).read_to_end(&mut jpeg))
                .map_err(|_| "页面读取失败")?;
            if jpeg.len() > MAX_IMAGE_BYTES
                || !jpeg.starts_with(b"\xff\xd8\xff")
                || !jpeg.ends_with(b"\xff\xd9")
            {
                return Err("页面图像无效或过大");
            }
            images.push(MessageImage {
                media_type: "image/jpeg".into(),
                data: base64::engine::general_purpose::STANDARD.encode(jpeg),
                detail: Some("high".into()),
                ..Default::default()
            });
        }
        self.total = Some(total);
        self.next += images.len();
        Ok(Batch {
            total,
            first,
            images,
        })
    }
}

#[derive(Default, Serialize)]
pub(super) struct Inspection {
    pub samples: Vec<Sample>,
    #[serde(skip)]
    pub documents: Vec<Document>,
    pub coverage: Vec<String>,
    pub defects: Vec<String>,
    pub limitations: Vec<String>,
    #[serde(skip)]
    pub images: Vec<MessageImage>,
}

#[derive(Serialize)]
pub(super) struct Sample {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub excerpt: String,
    pub digest: String,
}

/// Only the outcome and provenance persist. Raw text and image samples stay request-local.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ReviewRecord {
    pub turn: u32,
    pub accepted: bool,
    #[serde(default)]
    pub requested_revision: bool,
    pub findings: String,
    pub evidence: Vec<String>,
    pub lesson: String,
}

pub(super) fn sample(text: &str, limit: usize) -> String {
    let len = text.chars().count();
    if len <= limit {
        return text.to_owned();
    }
    let half = limit / 2;
    format!(
        "{} …[节选]… {}",
        text.chars().take(half).collect::<String>(),
        text.chars().skip(len - half).collect::<String>()
    )
}

impl Inspection {
    pub fn unavailable(reason: &str) -> Self {
        Self {
            limitations: vec![reason.into()],
            ..Default::default()
        }
    }

    fn add(&mut self, name: &str, kind: &'static str, text: &str, bytes: &[u8]) {
        let budget = (12_000usize.saturating_sub(
            self.samples
                .iter()
                .map(|s| s.excerpt.chars().count())
                .sum::<usize>(),
        ))
        .min(2800);
        if budget < 200 && !text.is_empty() {
            self.limitations
                .push("本轮节选已达上限，仍有内容未检查".into());
            return;
        }
        self.samples.push(Sample {
            id: format!("E{}", self.samples.len() + 1),
            name: sample(name, 160),
            kind,
            excerpt: crate::memory::redact::redact_ephemeral(&sample(text, budget)),
            digest: format!("{:x}", Sha256::digest(bytes))[..16].into(),
        });
    }

    #[cfg(test)]
    fn file(&mut self, name: &str, bytes: &[u8]) {
        self.extract(name, bytes, false);
    }

    fn extract(&mut self, name: &str, bytes: &[u8], rendered: bool) {
        let name = sample(name, 160);
        if bytes.is_empty() {
            self.defects.push(format!("{name} 为空文件"));
            return;
        }
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some("image/png")
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            Some("image/jpeg")
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            Some("image/webp")
        } else {
            None
        };
        if let Some(mime) = mime {
            if self.images.len() >= MAX_IMAGES || bytes.len() > MAX_IMAGE_BYTES {
                self.limitations
                    .push(format!("{name} 超出图片验收上限（最多4张，每张2 MiB）"));
                return;
            }
            self.images.push(MessageImage {
                media_type: mime.into(),
                data: base64::engine::general_purpose::STANDARD.encode(bytes),
                ..Default::default()
            });
            self.add(
                &name,
                "image",
                &format!("附图 {}", self.images.len()),
                bytes,
            );
            return;
        }
        let (kind, text) = match ext.as_str() {
            "pptx" | "docx" | "xlsx" => match office_text(bytes, &ext) {
                Ok(text) => ("office_text_only", text),
                Err(reason) => {
                    self.limitations.push(format!("{name} {reason}"));
                    return;
                }
            },
            "pdf" if bytes.starts_with(b"%PDF-") && bytes.len() <= 8 * 1024 * 1024 => {
                let text = std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(bytes))
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
                ("pdf_text_only", text)
            }
            "png" | "jpeg" | "jpg" | "webp" | "pdf" => {
                self.limitations
                    .push(format!("{name} 格式异常或超出验收大小上限"));
                return;
            }
            _ => match std::str::from_utf8(bytes) {
                Ok(text) if !text.contains('\0') => {
                    if text.trim().is_empty() {
                        self.defects.push(format!("{name} 没有正文"));
                        return;
                    }
                    if ext == "json" && serde_json::from_str::<serde_json::Value>(text).is_err() {
                        self.defects.push(format!("{name} JSON 解析失败"));
                        return;
                    }
                    ("text", sample(text, 3000))
                }
                _ => {
                    self.limitations
                        .push(format!("{name} 暂不支持直接读取，请提供可检查的预览"));
                    return;
                }
            },
        };
        if rendered && text.trim().is_empty() {
            return;
        }
        if text.trim().is_empty() {
            self.limitations
                .push(format!("{name} 未能提取正文，请提供页面预览"));
        } else {
            self.add(&name, kind, &text, bytes);
        }
    }

    pub fn collect(
        session: &str,
        task: &str,
        revision: u32,
        result: &TaskResult,
        had_files: bool,
    ) -> Self {
        let Ok(deliveries) = work_artifacts::list_deliveries(session) else {
            return Self::unavailable("无法读取交付记录");
        };
        let delivery = deliveries
            .iter()
            .find(|d| d.task_id == task && d.revision == revision);
        let mut out = Self::default();
        if let Some(d) = delivery {
            out.delivery(session, d);
        }
        if !result.remaining_work.is_empty() || result.status == TaskStatus::Partial {
            out.defects
                .push("工作侧仍有未完成项，请核对剩余要求".into());
        }
        if !result.status.is_settled() && result.status != TaskStatus::Partial {
            out.limitations.push("本轮受阻或未正常结束".into());
        }
        if out.documents.is_empty()
            && out.samples.is_empty()
            && out.limitations.is_empty()
            && out.defects.is_empty()
        {
            if (had_files || !result.artifacts.is_empty()) && result.status != TaskStatus::Dropped {
                out.defects
                    .push("本轮没有可检查的交付快照或变更差异，请重新提交实际产物".into());
            } else if !result.summary.trim().is_empty() {
                out.add(
                    "本轮文字答复",
                    "answer_only",
                    &result.summary,
                    result.summary.as_bytes(),
                );
            } else {
                out.defects.push("未收到可验收的结果".into());
            }
        }
        out
    }

    fn delivery(&mut self, session: &str, delivery: &Delivery) {
        if delivery.artifact_ids.len() > MAX_FILES || delivery.changes.len() > MAX_FILES {
            self.limitations
                .push("超出单轮文件抽检数量，需分批检查".into());
        }
        let mut remaining = work_artifacts::MAX_BYTES;
        let mut files = Vec::new();
        for id in delivery.artifact_ids.iter().take(MAX_FILES) {
            let Ok(Some((meta, bytes))) = work_artifacts::read(session, id) else {
                self.limitations.push("交付快照不可读".into());
                continue;
            };
            if bytes.len() > remaining {
                self.limitations.push("本轮快照超过32 MiB".into());
                break;
            }
            remaining -= bytes.len();
            if meta.sha256 != format!("{:x}", Sha256::digest(&bytes)) {
                self.limitations.push("快照内容与交付时不一致".into());
                continue;
            }
            files.push((meta.name, bytes));
        }
        files.sort_by_key(|(name, _)| document_extension(name).is_none());
        for (name, bytes) in files {
            let mut document = false;
            if let Some(ext) = document_extension(&name).filter(|_| !bytes.is_empty()) {
                match Document::new(&name, &ext, &bytes) {
                    Ok(doc) => {
                        self.documents.push(doc);
                        document = true;
                    }
                    Err(reason) => self.limitations.push(format!("{name}：{reason}")),
                }
            }
            self.extract(&name, &bytes, document);
        }
        for change in delivery.changes.iter().take(MAX_FILES) {
            if !change.diff.trim().is_empty() {
                self.add(&change.path, "diff", &change.diff, change.diff.as_bytes());
            }
        }
    }
}

// Bounded, in-memory OOXML extraction. Never expand external references or run macros.
fn office_text(bytes: &[u8], ext: &str) -> Result<String, &'static str> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| "无法打开 Office 文件")?;
    if archive.len() > 4096 {
        return Err("压缩包条目过多");
    }
    let mut parts = Vec::new();
    for name in archive.file_names() {
        let index = match (ext, name) {
            ("docx", "word/document.xml") | ("xlsx", "xl/sharedStrings.xml") => Some(0),
            ("pptx", _) => name
                .strip_prefix("ppt/slides/slide")
                .and_then(|v| v.strip_suffix(".xml"))
                .and_then(|v| v.parse::<usize>().ok()),
            ("xlsx", _) => name
                .strip_prefix("xl/worksheets/sheet")
                .and_then(|v| v.strip_suffix(".xml"))
                .and_then(|v| v.parse::<usize>().ok()),
            _ => None,
        };
        if let Some(n) = index {
            parts.push((n, name.to_owned()));
        }
    }
    if parts.is_empty() || (ext == "xlsx" && !parts.iter().any(|(n, _)| *n > 0)) {
        return Err("缺少文档主体");
    }
    parts.sort_unstable();
    let mut remaining = MAX_XML;
    let mut output = String::new();
    let count = parts.len();
    for (i, (_, path)) in parts.into_iter().enumerate() {
        if count > 24 && i >= 12 && i < count - 12 {
            continue;
        }
        let mut xml = Vec::new();
        archive
            .by_name(&path)
            .map_err(|_| "无法打开文档主体")?
            .take(remaining + 1)
            .read_to_end(&mut xml)
            .map_err(|_| "无法解压文档主体")?;
        remaining = remaining
            .checked_sub(xml.len() as u64)
            .ok_or("解压内容过大")?;
        let mut reader = Reader::from_reader(xml.as_slice());
        let mut text = String::new();
        let mut in_text = false;
        loop {
            match reader.read_event().map_err(|_| "文档 XML 异常")? {
                Event::Start(e) => in_text = matches!(e.local_name().as_ref(), b"t" | b"v" | b"f"),
                Event::End(_) => in_text = false,
                Event::Text(e) if in_text => {
                    text.push_str(&e.decode().map_err(|_| "文字编码异常")?);
                    text.push(' ');
                }
                Event::GeneralRef(e) if in_text => {
                    text.push('&');
                    text.push_str(&e.decode().map_err(|_| "引用编码异常")?);
                    text.push(';');
                }
                Event::DocType(_) => return Err("不解析外部实体"),
                Event::Eof => break,
                _ => {}
            }
        }
        if !text.trim().is_empty() {
            output.push_str(&format!(
                "[{path}, part {}/{}] {}\n",
                i + 1,
                count,
                sample(&text, 2800)
            ));
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn office(fields: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for &(path, text) in fields {
            zip.start_file(path, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn reviews_real_content_in_numeric_slide_order_without_notes_or_external_objects() {
        let mut out = Inspection::default();
        out.file(
            "demo.pptx",
            &office(&[
                ("ppt/slides/slide10.xml", "<a:t>结论</a:t>"),
                ("ppt/slides/slide2.xml", "<a:t>对比</a:t>"),
                ("ppt/notesSlides/notesSlide1.xml", "<a:t>不读取备注</a:t>"),
            ]),
        );
        out.file(
            "report.docx",
            &office(&[("word/document.xml", "<w:t>报告正文</w:t>")]),
        );
        out.file(
            "data.xlsx",
            &office(&[(
                "xl/worksheets/sheet1.xml",
                "<c><f>SUM(A1:A3)</f><v>34</v></c>",
            )]),
        );
        assert!(out.limitations.is_empty());
        let slides = &out.samples[0].excerpt;
        assert!(slides.find("对比").unwrap() < slides.find("结论").unwrap());
        assert!(!slides.contains("备注"));
        assert!(out.samples[1].excerpt.contains("报告正文"));
        assert!(out.samples[2].excerpt.contains("SUM(A1:A3)"));
        assert!(out.images.is_empty());
    }

    #[test]
    #[ignore = "Requires a local renderer and VIVIAN_REVIEW_FIXTURES with input.{pptx,docx,xlsx,pdf}"]
    fn renders_office_and_pdf_snapshots_locally() {
        let root = std::path::PathBuf::from(std::env::var_os("VIVIAN_REVIEW_FIXTURES").unwrap());
        for ext in ["pptx", "docx", "xlsx", "pdf"] {
            let bytes = std::fs::read(root.join(format!("input.{ext}"))).unwrap();
            let mut doc = Document::new("review", ext, &bytes).unwrap();
            let mut seen = 0;
            loop {
                let batch = doc.render().unwrap();
                assert_eq!(batch.first, seen + 1);
                assert!((1..=4).contains(&batch.images.len()));
                assert!(batch.images.iter().all(|im| im.data.len() > 1024));
                seen += batch.images.len();
                if seen == batch.total {
                    break;
                }
            }
            assert_eq!(seen, doc.total.unwrap());
        }
    }

    #[test]
    fn images_are_request_only_and_never_serialized_into_text_evidence() {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[10, 20, 30]).unwrap();
        }
        let mut out = Inspection::default();
        out.file("page-1.png", &bytes);
        assert_eq!(out.samples[0].kind, "image");
        assert_eq!(out.images[0].media_type, "image/png");
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(&out.images[0].data)
                .unwrap(),
            bytes
        );
        assert!(!serde_json::to_string(&out)
            .unwrap()
            .contains(&out.images[0].data));
    }

    #[test]
    fn malformed_empty_and_oversized_files_do_not_count_as_reviewed() {
        let mut out = Inspection::default();
        out.file("broken.pptx", b"not a zip");
        out.file("empty.txt", b"  ");
        out.file("bad.json", b"{");
        out.file("bad.bin", &[255, 0, 255]);
        out.file("zero.txt", &[]);
        out.file("huge.png", &{
            let mut b = vec![0; MAX_IMAGE_BYTES + 1];
            b[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
            b
        });
        assert!(out.samples.is_empty());
        assert_eq!(out.defects.len(), 3);
        assert_eq!(out.limitations.len(), 3);
    }

    #[test]
    fn delivery_reads_session_snapshot_even_after_source_changes_and_rejects_old_revision() {
        let sid = format!("review-{}", uuid::Uuid::new_v4());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("report.md");
        std::fs::write(&file, "original snapshot").unwrap();
        let meta = work_artifacts::capture(
            &sid,
            &[dir.path().to_string_lossy().into_owned()],
            &file,
            "",
            1024,
        )
        .unwrap();
        work_artifacts::link_delivery_file(&sid, "job_a", &meta.id).unwrap();
        let result = crate::brain::work_contract::unvalidated_return(
            "done".into(),
            TaskStatus::Completed,
            vec![],
            vec![],
        );
        work_artifacts::record_delivery(&sid, "job_a", 1, &result, vec![]).unwrap();
        std::fs::write(&file, "not the delivery").unwrap();
        let current = Inspection::collect(&sid, "job_a", 1, &result, true);
        assert_eq!(current.samples[0].excerpt, "original snapshot");
        for (job, rev) in [("job_a", 2), ("job_b", 1)] {
            let wrong = Inspection::collect(&sid, job, rev, &result, true);
            assert!(wrong.samples.is_empty() && !wrong.defects.is_empty());
        }
        work_artifacts::remove_session(&sid).unwrap();
    }
}
