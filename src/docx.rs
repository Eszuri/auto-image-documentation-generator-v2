use crate::image_item::{decode_oriented_image, ImageItem};
use crate::session::{
    is_os_shutdown_requested, register_active_temp_docx, unregister_active_temp_docx,
};
use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{ImageDecoder, ImageFormat, ImageReader};
use std::fs::{self, File};
use std::io::{BufWriter, Cursor, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const EMUS_PER_INCH: f64 = 914_400.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DimensionMode {
    BasedOnWidth = 0,
    BasedOnHeight = 1,
}

impl DimensionMode {
    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::BasedOnHeight,
            _ => Self::BasedOnWidth,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutMode {
    AutoFlowLeftToRight = 0,
    OnePerRowCentered = 1,
    OnePerPageWithBreak = 2,
}

impl LayoutMode {
    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::OnePerRowCentered,
            2 => Self::OnePerPageWithBreak,
            _ => Self::AutoFlowLeftToRight,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarginMode {
    Normal = 0,
    Narrow = 1,
    Moderate = 2,
    Wide = 3,
    Zero = 4,
}

impl MarginMode {
    pub fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Narrow,
            2 => Self::Moderate,
            3 => Self::Wide,
            4 => Self::Zero,
            _ => Self::Normal,
        }
    }

    fn dxa_margins(self) -> (i32, i32, u32, u32) {
        // 1 inch = 1440 dxa
        match self {
            Self::Narrow => (720, 720, 720, 720),
            Self::Moderate => (1440, 1440, 1080, 1080),
            Self::Wide => (1440, 1440, 2880, 2880),
            Self::Zero => (0, 0, 0, 0),
            Self::Normal => (1440, 1440, 1440, 1440),
        }
    }
}

#[derive(Debug, Clone)]
pub struct DocxParams {
    pub dimension_value: f64,
    pub dimension_mode: DimensionMode,
    pub use_inches: bool,
    pub layout_mode: LayoutMode,
    pub margin_mode: MarginMode,
}

#[derive(Debug)]
pub enum DocxError {
    Cancelled,
    Io(String),
}

impl std::fmt::Display for DocxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => write!(f, "Proses dibatalkan oleh pengguna."),
            Self::Io(msg) => write!(f, "{}", msg),
        }
    }
}

pub fn generate_docx<F>(
    images: &[ImageItem],
    output_path: &Path,
    params: &DocxParams,
    cancel_flag: &AtomicBool,
    mut on_progress: F,
) -> Result<(), DocxError>
where
    F: FnMut(u8),
{
    if images.is_empty() {
        return Err(DocxError::Io(
            "Tidak ada file gambar untuk diproses.".to_string(),
        ));
    }

    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent).map_err(|e| DocxError::Io(e.to_string()))?;
        }
    }

    let tmp_path = output_path.with_extension("docx.tmp");
    register_active_temp_docx(&tmp_path);
    let result = write_docx_archive(images, &tmp_path, params, cancel_flag, &mut on_progress);

    match result {
        Ok(()) => {
            if output_path.exists() {
                if let Err(e) = fs::remove_file(output_path) {
                    let _ = fs::remove_file(&tmp_path);
                    unregister_active_temp_docx();
                    return Err(DocxError::Io(format!(
                        "Gagal menimpa file tujuan (mungkin sedang dibuka di Word): {}",
                        e
                    )));
                }
            }
            let rename_res =
                fs::rename(&tmp_path, output_path).map_err(|e| DocxError::Io(e.to_string()));
            if rename_res.is_err() {
                let _ = fs::remove_file(&tmp_path);
            }
            unregister_active_temp_docx();
            rename_res
        }
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            unregister_active_temp_docx();
            Err(err)
        }
    }
}

fn inspect_format_and_orientation(path: &Path) -> (Option<ImageFormat>, Orientation) {
    if let Ok(reader) = ImageReader::open(path).and_then(|r| r.with_guessed_format()) {
        let fmt = reader.format();
        if let Ok(mut dec) = reader.into_decoder() {
            let ori = dec.orientation().unwrap_or(Orientation::NoTransforms);
            return (fmt, ori);
        }
        return (fmt, Orientation::NoTransforms);
    }
    (ImageFormat::from_path(path).ok(), Orientation::NoTransforms)
}

fn write_docx_archive<F>(
    images: &[ImageItem],
    tmp_path: &Path,
    params: &DocxParams,
    cancel_flag: &AtomicBool,
    on_progress: &mut F,
) -> Result<(), DocxError>
where
    F: FnMut(u8),
{
    let file = File::create(tmp_path).map_err(|e| DocxError::Io(e.to_string()))?;
    let writer = BufWriter::with_capacity(256 * 1024, file);
    let mut zip = ZipWriter::new(writer);

    let xml_opts =
        SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let stored_opts =
        SimpleFileOptions::default().compression_method(CompressionMethod::Stored);

    let target_inches = if params.use_inches {
        params.dimension_value
    } else {
        params.dimension_value / 2.54
    };

    let total = images.len();
    let mut rels_xml = String::with_capacity(256 + total * 140);
    rels_xml.push_str(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#);
    rels_xml.push_str(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );

    let mut body_xml = String::with_capacity(1024 + total * 1200);
    if params.layout_mode == LayoutMode::AutoFlowLeftToRight {
        body_xml.push_str(
            r#"<w:p><w:pPr><w:jc w:val="left"/><w:spacing w:before="120" w:after="120" w:line="280" w:lineRule="auto"/></w:pPr>"#,
        );
    }

    for (idx, item) in images.iter().enumerate() {
        if cancel_flag.load(Ordering::Relaxed) || is_os_shutdown_requested() {
            return Err(DocxError::Cancelled);
        }

        let num = idx + 1;
        let rel_id = format!("rIdImg{}", num);
        let (detected_fmt, orientation) = inspect_format_and_orientation(&item.file_path);

        let needs_orientation_bake = orientation != Orientation::NoTransforms;
        let needs_png_transcode = matches!(detected_fmt, Some(ImageFormat::WebP) | None)
            || (needs_orientation_bake && detected_fmt != Some(ImageFormat::Jpeg));

        let (media_filename, actual_w, actual_h) = if needs_png_transcode {
            let (dyn_img, _, _) = decode_oriented_image(&item.file_path).map_err(|e| {
                DocxError::Io(format!("Gagal membaca gambar '{}': {}", item.file_name, e))
            })?;
            let (w, h) = (dyn_img.width(), dyn_img.height());
            let entry_name = format!("word/media/image_{}.png", num);
            zip.start_file(&entry_name, stored_opts)
                .map_err(|e| DocxError::Io(e.to_string()))?;

            let mut png_buf = Cursor::new(Vec::new());
            dyn_img
                .write_to(&mut png_buf, ImageFormat::Png)
                .map_err(|e| DocxError::Io(e.to_string()))?;
            zip.write_all(png_buf.get_ref())
                .map_err(|e| DocxError::Io(e.to_string()))?;

            (format!("media/image_{}.png", num), w, h)
        } else if needs_orientation_bake && detected_fmt == Some(ImageFormat::Jpeg) {
            // Bake EXIF rotation directly into JPEG pixels so all Word versions render upright
            let (dyn_img, _, _) = decode_oriented_image(&item.file_path).map_err(|e| {
                DocxError::Io(format!("Gagal memutar EXIF '{}': {}", item.file_name, e))
            })?;
            let (w, h) = (dyn_img.width(), dyn_img.height());
            let entry_name = format!("word/media/image_{}.jpg", num);
            zip.start_file(&entry_name, stored_opts)
                .map_err(|e| DocxError::Io(e.to_string()))?;

            let mut jpg_buf = Vec::new();
            let rgb = dyn_img.to_rgb8();
            let mut encoder = JpegEncoder::new_with_quality(&mut jpg_buf, 92);
            encoder
                .encode_image(&rgb)
                .map_err(|e| DocxError::Io(e.to_string()))?;
            zip.write_all(&jpg_buf)
                .map_err(|e| DocxError::Io(e.to_string()))?;

            (format!("media/image_{}.jpg", num), w, h)
        } else {
            let safe_ext = match detected_fmt {
                Some(ImageFormat::Png) => "png",
                Some(ImageFormat::Gif) => "gif",
                Some(ImageFormat::Bmp) => "bmp",
                _ => "jpg",
            };
            let entry_name = format!("word/media/image_{}.{}", num, safe_ext);
            let opts = if safe_ext == "bmp" {
                xml_opts
            } else {
                stored_opts
            };
            zip.start_file(&entry_name, opts)
                .map_err(|e| DocxError::Io(e.to_string()))?;

            let mut src = File::open(&item.file_path).map_err(|e| {
                DocxError::Io(format!("Gagal membuka gambar '{}': {}", item.file_name, e))
            })?;
            std::io::copy(&mut src, &mut zip).map_err(|e| DocxError::Io(e.to_string()))?;

            (
                format!("media/image_{}.{}", num, safe_ext),
                item.original_width,
                item.original_height,
            )
        };

        rels_xml.push_str(&format!(
            r#"<Relationship Id="{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="{}"/>"#,
            rel_id, media_filename
        ));

        let (cx, cy) = calculate_emus(actual_w, actual_h, target_inches, params.dimension_mode);
        let drawing = build_drawing_xml(&rel_id, &item.file_name, cx, cy, num as u32);

        match params.layout_mode {
            LayoutMode::AutoFlowLeftToRight => {
                body_xml.push_str("<w:r>");
                body_xml.push_str(&drawing);
                body_xml.push_str("</w:r>");
                if idx + 1 < total {
                    body_xml.push_str(r#"<w:r><w:t xml:space="preserve"> </w:t></w:r>"#);
                }
            }
            LayoutMode::OnePerRowCentered => {
                body_xml.push_str(
                    r#"<w:p><w:pPr><w:jc w:val="center"/><w:spacing w:before="120" w:after="120"/></w:pPr><w:r>"#,
                );
                body_xml.push_str(&drawing);
                body_xml.push_str("</w:r></w:p>");
            }
            LayoutMode::OnePerPageWithBreak => {
                body_xml.push_str(
                    r#"<w:p><w:pPr><w:jc w:val="center"/><w:spacing w:before="120" w:after="120"/></w:pPr><w:r>"#,
                );
                body_xml.push_str(&drawing);
                body_xml.push_str("</w:r></w:p>");
                if idx + 1 < total {
                    body_xml.push_str(r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#);
                }
            }
        }

        let pct = (((idx + 1) as f64 / total as f64) * 100.0).round() as u8;
        on_progress(pct.min(100));
    }

    if params.layout_mode == LayoutMode::AutoFlowLeftToRight {
        body_xml.push_str("</w:p>");
    }

    let (top, bottom, left, right) = params.margin_mode.dxa_margins();
    body_xml.push_str(&format!(
        r#"<w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="{}" w:right="{}" w:bottom="{}" w:left="{}" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr>"#,
        top, right, bottom, left
    ));

    rels_xml.push_str("</Relationships>");

    zip.start_file("[Content_Types].xml", xml_opts)
        .map_err(|e| DocxError::Io(e.to_string()))?;
    zip.write_all(CONTENT_TYPES_XML.as_bytes())
        .map_err(|e| DocxError::Io(e.to_string()))?;

    zip.start_file("_rels/.rels", xml_opts)
        .map_err(|e| DocxError::Io(e.to_string()))?;
    zip.write_all(ROOT_RELS_XML.as_bytes())
        .map_err(|e| DocxError::Io(e.to_string()))?;

    zip.start_file("word/_rels/document.xml.rels", xml_opts)
        .map_err(|e| DocxError::Io(e.to_string()))?;
    zip.write_all(rels_xml.as_bytes())
        .map_err(|e| DocxError::Io(e.to_string()))?;

    zip.start_file("word/document.xml", xml_opts)
        .map_err(|e| DocxError::Io(e.to_string()))?;
    zip.write_all(DOCUMENT_HEADER_XML.as_bytes())
        .map_err(|e| DocxError::Io(e.to_string()))?;
    zip.write_all(body_xml.as_bytes())
        .map_err(|e| DocxError::Io(e.to_string()))?;
    zip.write_all(b"</w:body></w:document>")
        .map_err(|e| DocxError::Io(e.to_string()))?;

    let mut writer = zip.finish().map_err(|e| DocxError::Io(e.to_string()))?;
    writer.flush().map_err(|e| DocxError::Io(e.to_string()))?;
    if let Ok(inner_file) = writer.into_inner() {
        let _ = inner_file.sync_all();
    }
    Ok(())
}

fn calculate_emus(
    original_width_px: u32,
    original_height_px: u32,
    target_inches: f64,
    mode: DimensionMode,
) -> (i64, i64) {
    let w = original_width_px.max(1) as f64;
    let h = original_height_px.max(1) as f64;

    match mode {
        DimensionMode::BasedOnHeight => {
            let cy = (target_inches * EMUS_PER_INCH).round() as i64;
            let cx = (target_inches * (w / h) * EMUS_PER_INCH).round() as i64;
            (cx.max(1), cy.max(1))
        }
        DimensionMode::BasedOnWidth => {
            let cx = (target_inches * EMUS_PER_INCH).round() as i64;
            let cy = (target_inches * (h / w) * EMUS_PER_INCH).round() as i64;
            (cx.max(1), cy.max(1))
        }
    }
}

fn build_drawing_xml(rel_id: &str, image_name: &str, cx: i64, cy: i64, index: u32) -> String {
    let escaped_name = escape_xml(image_name);
    format!(
        concat!(
            r#"<w:drawing>"#,
            r#"<wp:inline distT="0" distB="0" distL="0" distR="0">"#,
            r#"<wp:extent cx="{cx}" cy="{cy}"/>"#,
            r#"<wp:effectExtent l="0" t="0" r="0" b="0"/>"#,
            r#"<wp:docPr id="{id}" name="Image_{id}" descr="{descr}"/>"#,
            r#"<wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect="1"/></wp:cNvGraphicFramePr>"#,
            r#"<a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">"#,
            r#"<pic:pic>"#,
            r#"<pic:nvPicPr>"#,
            r#"<pic:cNvPr id="{id}" name="Picture_{id}"/>"#,
            r#"<pic:cNvPicPr/>"#,
            r#"</pic:nvPicPr>"#,
            r#"<pic:blipFill>"#,
            r#"<a:blip r:embed="{rel}" cstate="print"/>"#,
            r#"<a:stretch><a:fillRect/></a:stretch>"#,
            r#"</pic:blipFill>"#,
            r#"<pic:spPr>"#,
            r#"<a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>"#,
            r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom>"#,
            r#"</pic:spPr>"#,
            r#"</pic:pic>"#,
            r#"</a:graphicData></a:graphic>"#,
            r#"</wp:inline>"#,
            r#"</w:drawing>"#,
        ),
        cx = cx,
        cy = cy,
        id = index,
        descr = escaped_name,
        rel = rel_id
    )
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

const CONTENT_TYPES_XML: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
    r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
    r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
    r#"<Default Extension="xml" ContentType="application/xml"/>"#,
    r#"<Default Extension="png" ContentType="image/png"/>"#,
    r#"<Default Extension="jpg" ContentType="image/jpeg"/>"#,
    r#"<Default Extension="jpeg" ContentType="image/jpeg"/>"#,
    r#"<Default Extension="gif" ContentType="image/gif"/>"#,
    r#"<Default Extension="bmp" ContentType="image/bmp"/>"#,
    r#"<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>"#,
    r#"</Types>"#,
);

const ROOT_RELS_XML: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
    r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
    r#"</Relationships>"#,
);

const DOCUMENT_HEADER_XML: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
    r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" "#,
    r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" "#,
    r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" "#,
    r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" "#,
    r#"xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">"#,
    r#"<w:body>"#,
);
