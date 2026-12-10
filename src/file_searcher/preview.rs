//! On-demand lightweight right-pane file preview loader (image thumbnail via WIC,
//! text snippet, folder item count, and file metadata).

use std::fs::File;
use std::io::Read;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapInterpolationModeFant, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

const FILE_ATTRIBUTE_OFFLINE_MASK: u32 = 0x0000_1000 | 0x0004_0000 | 0x0040_0000;

/// Loaded preview payload displayed in the optional right-side Spotlight preview pane.
#[derive(Clone, Debug)]
pub struct PreviewData {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub kind_label: String,
    pub size_label: String,
    pub modified_label: String,
    pub text_snippet: Option<String>,
    pub image_bgra: Option<(u32, u32, Vec<u8>)>,
}

/// Synchronously loads a lightweight preview (fast-bounded I/O, called on a COM-initialized background worker).
pub fn load_preview(path: &str, name: &str, is_dir: bool) -> PreviewData {
    let p = Path::new(path);
    let meta = std::fs::metadata(p).ok();

    let modified_label = meta
        .as_ref()
        .map(|m| format_filetime_u64(m.last_write_time()))
        .unwrap_or_else(|| "-".into());

    if is_dir {
        let count_str = match std::fs::read_dir(p) {
            Ok(rd) => {
                let mut cnt = 0usize;
                for entry in rd {
                    if entry.is_ok() {
                        cnt += 1;
                        if cnt >= 1000 {
                            break;
                        }
                    }
                }
                if cnt >= 1000 {
                    "999+ 项".to_string()
                } else {
                    format!("{cnt} 项")
                }
            }
            Err(_) => "-".into(),
        };
        return PreviewData {
            path: path.to_string(),
            name: name.to_string(),
            is_dir: true,
            kind_label: "文件夹".into(),
            size_label: count_str,
            modified_label,
            text_snippet: None,
            image_bgra: None,
        };
    }

    let size_bytes = meta.as_ref().map_or(0, |m| m.len());
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let kind_label = if ext.is_empty() {
        "文件".into()
    } else {
        format!("{} 文件", ext.to_ascii_uppercase())
    };

    let mut image_bgra = None;
    let mut text_snippet = None;

    // Skip content reads for cloud/OneDrive offline placeholders so preview never forces remote downloads.
    let is_offline_placeholder = meta
        .as_ref()
        .is_some_and(|m| (m.file_attributes() & FILE_ATTRIBUTE_OFFLINE_MASK) != 0);

    if !is_offline_placeholder {
        if is_image_ext(&ext) && size_bytes > 0 && size_bytes <= 32 * 1024 * 1024 {
            image_bgra = decode_wic_thumbnail(path, 244, 154);
        } else if is_text_ext(&ext) && size_bytes > 0 {
            text_snippet = read_text_snippet(p);
        }
    }

    PreviewData {
        path: path.to_string(),
        name: name.to_string(),
        is_dir: false,
        kind_label,
        size_label: format_byte_size(size_bytes),
        modified_label,
        text_snippet,
        image_bgra,
    }
}

fn is_image_ext(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "webp" | "ico" | "tif" | "tiff"
    )
}

fn is_text_ext(ext: &str) -> bool {
    matches!(
        ext,
        "txt"
            | "md"
            | "markdown"
            | "rs"
            | "py"
            | "js"
            | "ts"
            | "tsx"
            | "jsx"
            | "json"
            | "toml"
            | "yaml"
            | "yml"
            | "xml"
            | "html"
            | "htm"
            | "css"
            | "scss"
            | "ini"
            | "cfg"
            | "conf"
            | "log"
            | "csv"
            | "bat"
            | "cmd"
            | "ps1"
            | "sh"
            | "c"
            | "h"
            | "cpp"
            | "hpp"
            | "java"
            | "go"
            | "sql"
            | "ignore"
            | "gitignore"
            | "env"
    )
}

fn read_text_snippet(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut buf = vec![0u8; 2048];
    let n = file.read(&mut buf).ok()?;
    buf.truncate(n);
    if buf.is_empty() || buf.iter().take(256).any(|&b| b == 0) {
        return None;
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines = Vec::new();
    for line in text.lines().take(12) {
        let trimmed: String = line.chars().take(48).collect();
        lines.push(trimmed);
    }
    let joined = lines.join("\n").trim().to_string();
    (!joined.is_empty()).then_some(joined)
}

fn decode_wic_thumbnail(path: &str, max_w: u32, max_h: u32) -> Option<(u32, u32, Vec<u8>)> {
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let decoder = factory
            .CreateDecoderFromFilename(
                PCWSTR(wide.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let mut src_w = 0u32;
        let mut src_h = 0u32;
        frame.GetSize(&mut src_w, &mut src_h).ok()?;
        if src_w == 0 || src_h == 0 {
            return None;
        }
        let scale = ((max_w as f32) / (src_w as f32))
            .min((max_h as f32) / (src_h as f32))
            .min(1.0);
        let dst_w = ((src_w as f32) * scale).round().max(1.0) as u32;
        let dst_h = ((src_h as f32) * scale).round().max(1.0) as u32;

        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&frame, dst_w, dst_h, WICBitmapInterpolationModeFant)
            .ok()?;
        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &scaler,
                &GUID_WICPixelFormat32bppPBGRA,
                windows::Win32::Graphics::Imaging::WICBitmapDitherTypeNone,
                None,
                0.0,
                windows::Win32::Graphics::Imaging::WICBitmapPaletteTypeCustom,
            )
            .ok()?;
        let stride = dst_w * 4;
        let mut pixels = vec![0u8; (stride * dst_h) as usize];
        converter.CopyPixels(std::ptr::null(), stride, &mut pixels).ok()?;
        Some((dst_w, dst_h, pixels))
    }
}

pub fn format_byte_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_filetime_u64(ft_ticks: u64) -> String {
    if ft_ticks == 0 {
        return "-".into();
    }
    let ft = windows::Win32::Foundation::FILETIME {
        dwLowDateTime: (ft_ticks & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (ft_ticks >> 32) as u32,
    };
    unsafe {
        let mut local_ft = windows::Win32::Foundation::FILETIME::default();
        let mut sys = windows::Win32::Foundation::SYSTEMTIME::default();
        if windows::Win32::Storage::FileSystem::FileTimeToLocalFileTime(&ft, &mut local_ft).is_ok()
            && windows::Win32::System::Time::FileTimeToSystemTime(&local_ft, &mut sys).is_ok()
        {
            return format!(
                "{:04}-{:02}-{:02} {:02}:{:02}",
                sys.wYear, sys.wMonth, sys.wDay, sys.wHour, sys.wMinute
            );
        }
    }
    "-".into()
}
