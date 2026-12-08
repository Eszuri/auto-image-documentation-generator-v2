use egui::{ColorImage, TextureHandle};
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader};
use rayon::prelude::*;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::{SystemTime, UNIX_EPOCH};

pub const SUPPORTED_EXTENSIONS: &[&str] = &[".jpg", ".jpeg", ".png", ".bmp", ".webp", ".gif"];
pub const FILTER_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "bmp", "webp", "gif"];

const THUMBNAIL_MAX_WIDTH: u32 = 450;
const FULL_PREVIEW_MAX_DIM: u32 = 3840;

#[derive(Clone)]
pub struct ImageItem {
    pub id: u64,
    pub file_path: PathBuf,
    pub file_name: String,
    pub file_size_text: String,
    pub file_time: SystemTime,
    pub original_width: u32,
    pub original_height: u32,
    pub is_selected: bool,
    pub thumbnail: Option<TextureHandle>,
}

impl ImageItem {
    pub fn from_path_fast(id: u64, path: PathBuf) -> Option<Self> {
        let meta = fs::metadata(&path).ok()?;
        if !meta.is_file() {
            return None;
        }

        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "gambar".to_string());

        let file_time = meta
            .modified()
            .or_else(|_| meta.created())
            .unwrap_or(UNIX_EPOCH);

        let (original_width, original_height) = probe_dimensions(&path);

        Some(Self {
            id,
            file_path: path,
            file_name,
            file_size_text: format_file_size(meta.len()),
            file_time,
            original_width,
            original_height,
            is_selected: false,
            thumbnail: None,
        })
    }
}

pub fn orientation_swaps_axes(orientation: Orientation) -> bool {
    matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

pub fn probe_dimensions(path: &Path) -> (u32, u32) {
    // Read header + EXIF orientation via ImageReader without decoding pixel buffer
    if let Ok(reader) = ImageReader::open(path).and_then(|r| r.with_guessed_format()) {
        if let Ok(mut decoder) = reader.into_decoder() {
            let (w, h) = decoder.dimensions();
            if w > 0 && h > 0 {
                let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
                return if orientation_swaps_axes(orientation) {
                    (h, w)
                } else {
                    (w, h)
                };
            }
        }
    }

    if let Ok(dim) = imagesize::size(path) {
        if dim.width > 0 && dim.height > 0 {
            return (dim.width as u32, dim.height as u32);
        }
    }
    (800, 600)
}

pub fn decode_oriented_image(
    path: &Path,
) -> Result<(DynamicImage, Orientation, Option<image::ImageFormat>), String> {
    let reader = ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let format = reader.format();
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut dyn_img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    if orientation != Orientation::NoTransforms {
        dyn_img.apply_orientation(orientation);
    }
    Ok((dyn_img, orientation, format))
}

pub fn is_supported_image(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let dot_ext = format!(".{}", ext.to_ascii_lowercase());
    SUPPORTED_EXTENSIONS.contains(&dot_ext.as_str())
}

pub fn collect_image_paths<I, P>(inputs: I) -> Vec<PathBuf>
where
    I: IntoIterator<Item = P>,
    P: AsRef<Path>,
{
    let mut seen = HashSet::new();
    let mut result = Vec::new();

    for raw in inputs {
        let p = raw.as_ref();
        if p.is_file() && is_supported_image(p) {
            let key = canonical_dedup_key(p);
            if seen.insert(key) {
                result.push(p.to_path_buf());
            }
        } else if p.is_dir() {
            if let Ok(entries) = fs::read_dir(p) {
                let mut dir_files: Vec<PathBuf> = entries
                    .filter_map(|e| e.ok().map(|d| d.path()))
                    .filter(|fp| fp.is_file() && is_supported_image(fp))
                    .collect();
                dir_files.sort_by(|a, b| {
                    let an = a.file_name().unwrap_or_default().to_string_lossy();
                    let bn = b.file_name().unwrap_or_default().to_string_lossy();
                    natural_cmp_ignore_case(&an, &bn)
                });
                for fp in dir_files {
                    let key = canonical_dedup_key(&fp);
                    if seen.insert(key) {
                        result.push(fp);
                    }
                }
            }
        }
    }

    result
}

pub fn canonical_dedup_key(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_ascii_lowercase()
}

pub fn spawn_thumbnail_jobs(
    jobs: Vec<(u64, PathBuf)>,
    tx: Sender<(u64, ColorImage)>,
    ctx: egui::Context,
) {
    if jobs.is_empty() {
        return;
    }

    std::thread::spawn(move || {
        jobs.into_par_iter()
            .for_each_with(tx, |sender, (id, path)| {
                if let Some(color_img) = decode_scaled_color_image(&path, THUMBNAIL_MAX_WIDTH) {
                    let _ = sender.send((id, color_img));
                    ctx.request_repaint();
                }
            });
    });
}

pub fn load_full_preview_image(path: &Path) -> Option<ColorImage> {
    decode_scaled_color_image(path, FULL_PREVIEW_MAX_DIM)
}

fn decode_scaled_color_image(path: &Path, max_dim: u32) -> Option<ColorImage> {
    let (dyn_img, _, _) = decode_oriented_image(path).ok()?;
    let (w, h) = (dyn_img.width(), dyn_img.height());
    let processed = if w > max_dim || h > max_dim {
        dyn_img.resize(max_dim, max_dim, FilterType::Triangle)
    } else {
        dyn_img
    };
    let rgba = processed.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

pub fn format_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{} B", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Natural numeric + case-insensitive comparison matching Windows Explorer order
/// (e.g. `2.jpg` < `10.jpg`, `Foto (2).jpg` < `Foto (10).jpg`, arbitrary-length digits without overflow).
fn natural_cmp_ignore_case(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let (mut ia, mut ib) = (0usize, 0usize);

    while ia < ab.len() && ib < bb.len() {
        if ab[ia].is_ascii_digit() && bb[ib].is_ascii_digit() {
            let start_a = ia;
            while ia < ab.len() && ab[ia] == b'0' {
                ia += 1;
            }
            let sig_a = ia;
            while ia < ab.len() && ab[ia].is_ascii_digit() {
                ia += 1;
            }

            let start_b = ib;
            while ib < bb.len() && bb[ib] == b'0' {
                ib += 1;
            }
            let sig_b = ib;
            while ib < bb.len() && bb[ib].is_ascii_digit() {
                ib += 1;
            }

            let digits_a = &ab[sig_a..ia];
            let digits_b = &bb[sig_b..ib];
            match digits_a
                .len()
                .cmp(&digits_b.len())
                .then_with(|| digits_a.cmp(digits_b))
                .then_with(|| (ia - start_a).cmp(&(ib - start_b)))
            {
                Ordering::Equal => continue,
                non_eq => return non_eq,
            }
        }

        // Compare non-digit characters case-insensitively (UTF-8 safe via char decoding)
        let ca = a[ia..].chars().next().unwrap_or('\0');
        let cb = b[ib..].chars().next().unwrap_or('\0');
        ia += ca.len_utf8();
        ib += cb.len_utf8();

        let ord = ca.to_lowercase().cmp(cb.to_lowercase());
        if ord != Ordering::Equal {
            return ord;
        }
    }

    ab.len().cmp(&bb.len())
}
