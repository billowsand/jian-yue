//! Common read-only model and renderer dispatch for OFD and PDF.
use crate::{
    model::*,
    parser,
    render::{Rendered, Renderer},
};
use anyhow::{Context, Result, ensure};
use sha2::Digest;
use std::{
    collections::BTreeSet,
    ops::Deref,
    path::Path,
    sync::{Arc, Mutex},
};

/// Optional phase timing for diagnosing slow PDFs. Enabled by setting
/// `JIANYUE_OPEN_TRACE=1`; output goes to stderr and the reader is unaffected.
pub(crate) struct OpenTrace(std::time::Instant);
impl OpenTrace {
    pub(crate) fn start() -> Self {
        Self(std::time::Instant::now())
    }
    pub(crate) fn mark(&self, label: &str) {
        if std::env::var_os("JIANYUE_OPEN_TRACE").is_some() {
            eprintln!(
                "[open-trace] {label}: {:.0}ms",
                self.0.elapsed().as_secs_f64() * 1000.0
            );
        }
    }
}

/// 解析结果里是否存在字体字典（含对象流中的字体）。
fn has_font_objects(document: &lopdf::Document) -> bool {
    document.objects.values().any(|object| {
        object.as_dict().is_ok_and(|dict| {
            dict.get(b"Type")
                .and_then(lopdf::Object::as_name)
                .is_ok_and(|name| name == b"Font")
        })
    })
}

/// 逐页提取文字。页数多时按页分块并行；单页失败只影响该页。
fn extract_text_pages(
    document: &lopdf::Document,
    page_count: usize,
) -> (Vec<String>, Vec<(usize, String)>) {
    let mut texts = vec![String::new(); page_count];
    let mut errors = vec![];
    let threads = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
        .clamp(1, 4);
    if page_count < 32 || threads == 1 {
        for (index, slot) in texts.iter_mut().enumerate() {
            match extract_text_page(document, index) {
                Ok(text) => *slot = text,
                Err(message) => errors.push((index, message)),
            }
        }
        return (texts, errors);
    }
    let chunk = page_count.div_ceil(threads);
    let results: Vec<(usize, Result<String, String>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|thread| {
                let start = thread * chunk;
                let end = ((thread + 1) * chunk).min(page_count);
                scope.spawn(move || {
                    (start..end)
                        .map(|index| (index, extract_text_page(document, index)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|handle| handle.join().ok())
            .flatten()
            .collect()
    });
    for (index, result) in results {
        match result {
            Ok(text) => texts[index] = text,
            Err(message) => errors.push((index, message)),
        }
    }
    (texts, errors)
}

fn extract_text_page(document: &lopdf::Document, index: usize) -> Result<String, String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        document.extract_text(&[(index + 1) as u32])
    })) {
        Ok(Ok(text)) => Ok(text),
        Ok(Err(error)) => Err(format!("文字提取失败，仍可阅读页面: {error}")),
        Err(_) => Err("文字提取异常，仍可阅读页面".into()),
    }
}

/// 简单子串查找：比 `windows(n).any()` 少一层闭包，用来判断 PDF 是否含字体资源。
fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    let first = needle[0];
    let mut at = 0;
    while let Some(offset) = haystack[at..].iter().position(|b| *b == first) {
        let start = at + offset;
        if haystack[start..].starts_with(needle) {
            return true;
        }
        at = start + 1;
    }
    false
}

pub struct Document {
    model: OfdDocument,
    pdf: Option<hayro::Pdf>,
    pdf_limitations: Vec<String>,
    origin: Option<Arc<Document>>,
    work: Option<Arc<crate::editing::Project>>,
    pub source_hash: String,
}
impl Deref for Document {
    type Target = OfdDocument;
    fn deref(&self) -> &Self::Target {
        &self.model
    }
}
impl Document {
    pub fn open(path: &Path, index: usize) -> Result<Self> {
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext == "pdf" {
            ensure!(index == 0, "PDF 不支持 OFD 包内多文档索引");
            ensure!(
                std::fs::metadata(path)?.len() <= 128 * 1024 * 1024,
                "PDF 文件超过 128 MiB 限制"
            );
            Self::pdf_from_bytes(std::fs::read(path)?)
        } else {
            Ok(Self {
                model: parser::open_document(path, index)?,
                pdf: None,
                pdf_limitations: vec![],
                origin: None,
                work: None,
                source_hash: crate::editing::source_hash(path)?,
            })
        }
    }
    pub fn from_ofd(model: OfdDocument) -> Self {
        Self {
            model,
            pdf: None,
            pdf_limitations: vec![],
            origin: None,
            work: None,
            source_hash: String::new(),
        }
    }
    pub fn is_pdf(&self) -> bool {
        self.origin
            .as_ref()
            .map(|d| d.is_pdf())
            .unwrap_or(self.pdf.is_some())
    }
    pub fn format(&self) -> &str {
        if self.is_pdf() { "PDF" } else { "OFD" }
    }
    pub fn report(&self) -> serde_json::Value {
        if self.is_pdf() {
            serde_json::json!({"reader_version":env!("CARGO_PKG_VERSION"),"format":"PDF","metadata":self.metadata,"pages":self.pages.len(),"issues":self.issues,"scope":"PDF 阅读提示，非 GB/T 42133 档案检查或签名验签"})
        } else {
            self.model.report()
        }
    }
    pub fn pdf_from_bytes(bytes: Vec<u8>) -> Result<Self> {
        ensure!(
            bytes.len() <= 128 * 1024 * 1024,
            "PDF 文件超过 128 MiB 限制"
        );
        let trace = OpenTrace::start();
        let source_hash = hex::encode(sha2::Sha256::digest(&bytes));
        trace.mark("read+hash");
        // 交叉引用错位的经典 xref 会让 hayro 退化为整文件扫描（大文件可达数分钟），
        // 也可能漏掉对象；先校验并在必要时重建，两侧解析器都使用重建后的副本。
        let mut xref_rebuilt = false;
        let bytes = if crate::pdf_repair::xref_looks_valid(&bytes) {
            bytes
        } else if let Some(repaired) = crate::pdf_repair::rebuild_xref(&bytes) {
            trace.mark("xref rebuild");
            xref_rebuilt = true;
            repaired
        } else {
            bytes
        };
        // Huge page counts are not useful with the eager text index anyway;
        // skip lopdf entirely and open them through the renderer.
        if bytes.len() > 8 * 1024 * 1024
            && let Ok(pdf) = hayro::Pdf::new(Arc::new(bytes.clone()))
            && pdf.pages().len() > 800
        {
            trace.mark("large-doc renderer probe");
            let version = if bytes.starts_with(b"%PDF-") && bytes.len() >= 8 {
                String::from_utf8_lossy(&bytes[5..8]).trim().to_string()
            } else {
                String::new()
            };
            let mut doc = Self::pdf_from_hayro(pdf, version, source_hash, false)?;
            trace.mark("renderer-only open");
            doc.model.issues.push(Issue {
                severity: "warning".into(),
                clause: "PDF".into(),
                location: "文档".into(),
                message: "PDF 页数超过 800，已用渲染模式打开；文字搜索、大纲和文字导出不可用。"
                    .into(),
            });
            return Ok(doc);
        }
        let (parsed, repaired) = match lopdf::Document::load_mem(&bytes) {
            Ok(parsed) => (parsed, None),
            Err(first_error) => {
                let repaired = crate::pdf_repair::rebuild_xref(&bytes)
                    .ok_or_else(|| anyhow::anyhow!("PDF 文件损坏或格式不支持: {first_error}"))?;
                let parsed = lopdf::Document::load_mem(&repaired)
                    .map_err(|e| anyhow::anyhow!("PDF 文件损坏或格式不支持: {e}"))?;
                (parsed, Some(repaired))
            }
        };
        let rebuilt_xref = xref_rebuilt || repaired.is_some();
        trace.mark("lopdf load");
        let encrypted = parsed.trailer.has(b"Encrypt");
        // 空打开密码的加密 PDF（以及 lopdf 只能读出空壳的 PDF）仍可由
        // Hayro 解密/渲染；此时退回只渲染模式，避免整份文档直接打不开。
        if encrypted || parsed.get_pages().is_empty() {
            return Self::pdf_renderer_only(bytes, source_hash, encrypted);
        }
        let base_bytes = repaired.as_deref().unwrap_or(&bytes);
        let (render_bytes, font_issues, pdf_limitations, text_repaired) =
            crate::pdf_fonts::prepare(&parsed, base_bytes)?;
        trace.mark("font/image prepare");
        let text_document = if text_repaired {
            lopdf::Document::load_mem(&render_bytes).ok()
        } else {
            None
        };
        trace.mark("text document reload");
        let pdf = hayro::Pdf::new(Arc::new(render_bytes))
            .map_err(|e| anyhow::anyhow!("PDF 解析失败: {e:?}"))?;
        trace.mark("hayro parse");
        let page_count = pdf.pages().len();
        trace.mark("page count");
        ensure!(
            page_count > 0 && page_count <= 20_000,
            "PDF 页面数量无效或超过 20000 页"
        );
        // 字体字典常在压缩对象流里，原始字节里看不到 `/Font`；以解析出的对象为准，
        // 再用原始字节兜底（直接写在页面资源里的字体字典）。
        let has_fonts = has_font_objects(&parsed) || contains_bytes(base_bytes, b"/Font");
        let extract_text = page_count <= 800 && has_fonts;
        let mut issues = font_issues;
        if !extract_text {
            issues.push(Issue {
                severity: "warning".into(),
                clause: "PDF".into(),
                location: "文档".into(),
                message: if page_count > 800 {
                    "PDF 页数超过 800，已跳过全文文字索引以加快打开；搜索和全文文字导出不可用。"
                        .into()
                } else {
                    "PDF 未包含字体资源（通常是扫描件，没有文字层）；已跳过全文索引以加快打开，搜索不可用。"
                        .into()
                },
            });
        }
        let info = parsed
            .trailer
            .get(b"Info")
            .ok()
            .and_then(|o| parsed.dereference(o).ok())
            .and_then(|(_, o)| o.as_dict().ok());
        let val = |name: &[u8]| {
            info.and_then(|i| i.get(name).ok())
                .and_then(|v| v.as_str().ok())
                .map(decode_string)
                .unwrap_or_default()
        };
        let metadata = Metadata {
            title: val(b"Title"),
            author: val(b"Author"),
            creator: val(b"Creator"),
            created: val(b"CreationDate"),
            modified: val(b"ModDate"),
            doc_id: String::new(),
            doc_type: "PDF".into(),
            version: parsed.version.clone(),
        };
        let mut pages = vec![];
        let text_source = text_document.as_ref().unwrap_or(&parsed);
        trace.mark("page loop start");
        // 文字索引是打开大文档的主要成本，逐页互不依赖，按页并行提取。
        let (texts, text_errors) = if extract_text {
            extract_text_pages(text_source, page_count)
        } else {
            (vec![String::new(); page_count], vec![])
        };
        for (i, message) in &text_errors {
            if issues.len() < 100 {
                issues.push(Issue {
                    severity: "warning".into(),
                    clause: "PDF".into(),
                    location: format!("第 {} 页", i + 1),
                    message: message.clone(),
                });
            }
        }
        trace.mark("text extraction");
        for (i, p) in pdf.pages().iter().enumerate() {
            let (w, h) = p.render_dimensions();
            ensure!(
                w.is_finite() && h.is_finite() && w > 0. && h > 0. && w <= 56000. && h <= 56000.,
                "PDF 页面尺寸无效或过大"
            );
            pages.push(Page {
                id: (i + 1).to_string(),
                area: Rect {
                    x: 0.,
                    y: 0.,
                    w: w * 25.4 / 72.,
                    h: h * 25.4 / 72.,
                },
                objects: vec![],
                resources: Resources::default(),
                text: texts.get(i).cloned().unwrap_or_default(),
            });
        }
        let toc = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| parsed.get_toc()))
            .ok()
            .and_then(|result| result.ok());
        trace.mark("outline");
        let outlines = toc
            .map(|toc| {
                toc.toc
                    .into_iter()
                    .map(|o| Outline {
                        title: o.title,
                        page: o.page.checked_sub(1).filter(|i| *i < pages.len()),
                        depth: o.level.saturating_sub(1),
                    })
                    .collect()
            })
            .unwrap_or_default();
        issues.push(Issue{severity:"info".into(),clause:"PDF".into(),location:"文档".into(),message:"本地只读显示；不执行 JavaScript、外部动作或表单脚本，未验证数字签名。交互表单、PDF 附件及部分高级渲染特性暂不支持。".into()});
        if rebuilt_xref {
            issues.push(Issue {
                severity: "info".into(),
                clause: "PDF".into(),
                location: "文档".into(),
                message: "PDF 交叉引用表或尾部结构不规范（如 CNKI ReaderEx 导出、部分线性化 PDF）；已按对象重建后打开，原文件保持不变。".into(),
            });
        }
        Ok(Self {
            model: OfdDocument {
                metadata,
                pages,
                outlines,
                attachments: vec![],
                issues,
                document_count: 1,
                signature_count: parsed
                    .objects
                    .values()
                    .filter(|o| {
                        o.as_dict().is_ok_and(|d| {
                            d.get(b"Type").and_then(lopdf::Object::as_name).ok() == Some(b"Sig")
                        })
                    })
                    .count(),
                copy_allowed: true,
                export_allowed: true,
                print_allowed: true,
            },
            pdf: Some(pdf),
            pdf_limitations,
            origin: None,
            work: None,
            source_hash,
        })
    }
    /// Fallback for PDFs that lopdf cannot fully read (for example AES-256 PDFs
    /// with an empty user password). Hayro can still decrypt and render them,
    /// but text/outline extraction is unavailable in this mode.
    fn pdf_renderer_only(bytes: Vec<u8>, source_hash: String, encrypted: bool) -> Result<Self> {
        let version = if bytes.starts_with(b"%PDF-") && bytes.len() >= 8 {
            String::from_utf8_lossy(&bytes[5..8]).trim().to_string()
        } else {
            String::new()
        };
        let pdf = hayro::Pdf::new(Arc::new(bytes)).map_err(|e| {
            if encrypted {
                anyhow::anyhow!("暂不支持需要密码的加密 PDF: {e:?}")
            } else {
                anyhow::anyhow!("PDF 解析失败: {e:?}")
            }
        })?;
        Self::pdf_from_hayro(pdf, version, source_hash, encrypted)
    }

    fn pdf_from_hayro(
        pdf: hayro::Pdf,
        version: String,
        source_hash: String,
        encrypted: bool,
    ) -> Result<Self> {
        ensure!(
            !pdf.pages().is_empty() && pdf.pages().len() <= 20_000,
            "PDF 页面数量无效或超过 20000 页"
        );
        let mut pages = vec![];
        for (i, p) in pdf.pages().iter().enumerate() {
            let (w, h) = p.render_dimensions();
            ensure!(
                w.is_finite() && h.is_finite() && w > 0. && h > 0. && w <= 56000. && h <= 56000.,
                "PDF 页面尺寸无效或过大"
            );
            pages.push(Page {
                id: (i + 1).to_string(),
                area: Rect {
                    x: 0.,
                    y: 0.,
                    w: w * 25.4 / 72.,
                    h: h * 25.4 / 72.,
                },
                objects: vec![],
                resources: Resources::default(),
                text: String::new(),
            });
        }
        let message = if encrypted {
            "PDF 使用空打开密码的加密保护；已用渲染引擎直接打开。文字搜索、大纲、文档检查和文字导出不可用，原文件保持不变。"
        } else {
            "PDF 结构无法被完整解析；已用渲染引擎直接打开。文字搜索、大纲、文档检查和文字导出不可用，原文件保持不变。"
        };
        let issues = vec![
            Issue {
                severity: "info".into(),
                clause: "PDF".into(),
                location: "文档".into(),
                message: "本地只读显示；不执行 JavaScript、外部动作或表单脚本，未验证数字签名。交互表单、PDF 附件及部分高级渲染特性暂不支持。".into(),
            },
            Issue {
                severity: "warning".into(),
                clause: "PDF".into(),
                location: "文档".into(),
                message: message.into(),
            },
        ];
        Ok(Self {
            model: OfdDocument {
                metadata: Metadata {
                    title: String::new(),
                    author: String::new(),
                    creator: String::new(),
                    created: String::new(),
                    modified: String::new(),
                    doc_id: String::new(),
                    doc_type: "PDF".into(),
                    version,
                },
                pages,
                outlines: vec![],
                attachments: vec![],
                issues,
                document_count: 1,
                signature_count: 0,
                copy_allowed: true,
                export_allowed: true,
                print_allowed: true,
            },
            pdf: Some(pdf),
            pdf_limitations: vec![],
            origin: None,
            work: None,
            source_hash,
        })
    }

    pub fn edited(origin: Arc<Document>, work: crate::editing::Project) -> Result<Self> {
        work.validate(&origin)?;
        if work != crate::editing::Project::new(&origin, origin.source_hash.clone()) {
            crate::editing::editable(&origin)?;
        }
        let mut model = origin.model.clone();
        model.pages = work
            .pages
            .iter()
            .map(|p| {
                let mut page = origin.pages[p.source].clone();
                page.area = work.area(&origin, p);
                for m in &p.marks {
                    if let crate::editing::Mark::Text { text, .. } = m {
                        page.text.push('\n');
                        page.text.push_str(text)
                    }
                }
                page
            })
            .collect();
        model.outlines.clear();
        for outline in &origin.outlines {
            if let Some(page) = outline
                .page
                .and_then(|p| work.pages.iter().position(|w| w.source == p))
            {
                let mut o = outline.clone();
                o.page = Some(page);
                model.outlines.push(o);
            }
        }
        Ok(Self {
            model,
            pdf: None,
            pdf_limitations: vec![],
            source_hash: origin.source_hash.clone(),
            origin: Some(origin),
            work: Some(Arc::new(work)),
        })
    }
    pub fn render(
        &self,
        renderer: &mut Renderer,
        index: usize,
        zoom: f32,
        rotation: u32,
    ) -> Result<Rendered> {
        ensure!(index < self.pages.len(), "页码超过文档范围");
        if let (Some(origin), Some(work)) = (&self.origin, &self.work) {
            let edit = &work.pages[index];
            let mut base = origin.render(renderer, edit.source, zoom, 0)?;
            crate::editing::paint(
                renderer,
                &mut base,
                origin.pages[edit.source].area,
                &edit.marks,
                zoom,
            )?;
            if edit.turns > 0 {
                base.pixmap = rotate(base.pixmap, edit.turns * 90)?;
            }
            if !rotation.is_multiple_of(360) {
                base.pixmap = rotate(base.pixmap, rotation)?;
            }
            return Ok(base);
        }
        let Some(pdf) = &self.pdf else {
            return renderer.render(&self.pages[index], zoom, rotation);
        };
        ensure!(zoom.is_finite() && zoom > 0. && zoom <= 16., "无效缩放比例");
        ensure!(rotation.is_multiple_of(90), "旋转角度必须是 90 的倍数");
        let page = &pdf.pages()[index];
        let (w, h) = page.render_dimensions();
        let scale = 96. / 72. * zoom;
        let width = (w * scale).ceil() as u32;
        let height = (h * scale).ceil() as u32;
        let mut result = self.render_pdf_page(pdf, index, scale, scale, width, height)?;
        if !rotation.is_multiple_of(360) {
            result.pixmap = rotate(result.pixmap, rotation)?;
        }
        Ok(result)
    }
    /// Renders exactly `width` x `height` pixels with independent axis scales.
    ///
    /// Used by the slideshow's stretch mode. Rotation is applied to the finished
    /// bitmap, so callers pass the dimensions of the rotated page.
    pub fn render_pixels(
        &self,
        renderer: &mut Renderer,
        index: usize,
        width: u32,
        height: u32,
        rotation: u32,
    ) -> Result<Rendered> {
        ensure!(index < self.pages.len(), "页码超过文档范围");
        ensure!(rotation.is_multiple_of(90), "旋转角度必须是 90 的倍数");
        ensure!(
            width > 0
                && height > 0
                && width <= 16384
                && height <= 16384
                && width as u64 * height as u64 <= 16_000_000,
            "渲染尺寸超过 1600 万像素限制，请降低渲染尺寸"
        );
        if let (Some(origin), Some(work)) = (&self.origin, &self.work) {
            let edit = &work.pages[index];
            // 页面永久旋转在标注之后应用，先出图的宽高要按「永久旋转 + 视图旋转」换轴。
            let (pre_w, pre_h) = if (edit.turns * 90 + rotation) % 180 == 90 {
                (height, width)
            } else {
                (width, height)
            };
            let mut base = origin.render_pixels(renderer, edit.source, pre_w, pre_h, 0)?;
            crate::editing::paint_pixels(
                renderer,
                &mut base,
                origin.pages[edit.source].area,
                &edit.marks,
                pre_w,
                pre_h,
            )?;
            if edit.turns > 0 {
                base.pixmap = rotate(base.pixmap, edit.turns * 90)?;
            }
            if !rotation.is_multiple_of(360) {
                base.pixmap = rotate(base.pixmap, rotation)?;
            }
            return Ok(base);
        }
        if let Some(pdf) = &self.pdf {
            let page = &pdf.pages()[index];
            let (w, h) = page.render_dimensions();
            ensure!(w > 0. && h > 0., "PDF 页面尺寸无效");
            let (pre_w, pre_h) = if rotation % 180 == 90 {
                (height, width)
            } else {
                (width, height)
            };
            let mut result =
                self.render_pdf_page(pdf, index, pre_w as f32 / w, pre_h as f32 / h, pre_w, pre_h)?;
            if !rotation.is_multiple_of(360) {
                result.pixmap = rotate(result.pixmap, rotation)?;
            }
            return Ok(result);
        }
        renderer.render_pixels(&self.pages[index], width, height, rotation)
    }
    fn render_pdf_page(
        &self,
        pdf: &hayro::Pdf,
        index: usize,
        x_scale: f32,
        y_scale: f32,
        width: u32,
        height: u32,
    ) -> Result<Rendered> {
        ensure!(
            width > 0
                && height > 0
                && width <= 16384
                && height <= 16384
                && width as u64 * height as u64 <= 16_000_000,
            "渲染尺寸超过 1600 万像素限制，请降低渲染尺寸"
        );
        let page = &pdf.pages()[index];
        let warnings = Arc::new(Mutex::new(
            self.pdf_limitations
                .iter()
                .cloned()
                .collect::<BTreeSet<String>>(),
        ));
        let sink = warnings.clone();
        let settings = hayro::InterpreterSettings {
            font_resolver: Arc::new(|query| match query {
                hayro::FontQuery::Standard(s) => Some(s.get_font_data()),
                hayro::FontQuery::Fallback(f) => {
                    let name = format!(
                        "{:?} {:?} {:?}",
                        f.font_name, f.font_family, f.post_script_name
                    )
                    .to_lowercase();
                    if [
                        "song", "hei", "kai", "fang", "cjk", "chinese", "gb", "宋", "黑", "楷",
                        "仿",
                    ]
                    .iter()
                    .any(|v| name.contains(v))
                    {
                        Some((Arc::new(crate::fonts::DEFAULT_CJK), 0))
                    } else {
                        Some(f.pick_standard_font().get_font_data())
                    }
                }
            }),
            warning_sink: Arc::new(move |w| {
                if let Ok(mut sink) = sink.lock()
                    && sink.len() < 100
                {
                    sink.insert(format!("PDF 渲染提示: {w:?}"));
                }
            }),
        };
        let pixels = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            hayro::render(
                page,
                &settings,
                &hayro::RenderSettings {
                    x_scale,
                    y_scale,
                    width: Some(width as u16),
                    height: Some(height as u16),
                },
            )
        }))
        .map_err(|_| anyhow::anyhow!("PDF 引擎无法渲染此页面，可尝试降低缩放或检查文件"))?;
        let mut pixmap = tiny_skia::Pixmap::new(width, height).context("PDF 页面内存不足")?;
        pixmap.data_mut().copy_from_slice(pixels.data_as_u8_slice());
        let warnings = warnings
            .lock()
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();
        Ok(Rendered { pixmap, warnings })
    }
}
fn decode_string(bytes: &[u8]) -> String {
    if bytes.starts_with(&[254, 255]) {
        String::from_utf16_lossy(
            &bytes[2..]
                .chunks_exact(2)
                .map(|v| u16::from_be_bytes([v[0], v[1]]))
                .collect::<Vec<_>>(),
        )
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}
fn rotate(src: tiny_skia::Pixmap, angle: u32) -> Result<tiny_skia::Pixmap> {
    let (w, h) = (src.width(), src.height());
    let (nw, nh) = if angle % 180 == 90 { (h, w) } else { (w, h) };
    let mut dst = tiny_skia::Pixmap::new(nw, nh).context("旋转内存不足")?;
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = match angle % 360 {
                90 => (h - 1 - y, x),
                180 => (w - 1 - x, h - 1 - y),
                270 => (y, w - 1 - x),
                _ => (x, y),
            };
            let a = ((y * w + x) * 4) as usize;
            let b = ((dy * nw + dx) * 4) as usize;
            dst.data_mut()[b..b + 4].copy_from_slice(&src.data()[a..a + 4]);
        }
    }
    Ok(dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderer_only_fallback_builds_pages_without_text() {
        let doc = Document::pdf_renderer_only(
            include_bytes!("../samples/demo.pdf").to_vec(),
            "test".into(),
            false,
        )
        .expect("renderer-only fallback");
        assert!(!doc.pages.is_empty());
        assert!(doc.pdf.is_some());
        assert!(doc.pages.iter().all(|page| page.text.is_empty()));
        assert!(
            doc.issues
                .iter()
                .any(|issue| issue.message.contains("渲染引擎直接打开"))
        );
    }
}
