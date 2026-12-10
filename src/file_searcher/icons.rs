//! Lightweight cached Windows Shell file/folder icon extractor for Direct2D rendering.

use std::collections::HashMap;
use std::mem::size_of;
use std::path::Path;
use std::ptr::null_mut;
use windows::core::PCWSTR;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1DCRenderTarget, D2D1_BITMAP_PROPERTIES,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::UI::Shell::{
    SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, DrawIconEx, DI_NORMAL, HICON};

const ICON_PX: u32 = 32;
const MAX_CACHE_ENTRIES: usize = 256;

/// Caches 32×32 premultiplied BGRA Shell icons keyed by extension (or full path for `.exe`/`.lnk`/`.ico`).
#[derive(Default)]
pub struct FileIconCache {
    /// Caches `Option<Vec<u8>>` so failed lookups are never retried on every frame / caret blink.
    pixels: HashMap<String, Option<Vec<u8>>>,
    bitmaps: HashMap<String, ID2D1Bitmap>,
}

impl FileIconCache {
    pub fn clear_bitmaps(&mut self) {
        self.bitmaps.clear();
    }

    /// Returns a Direct2D bitmap for `(path, is_dir)`, extracting via `SHGetFileInfoW` on first sight.
    pub fn get_or_load(
        &mut self,
        rt: &ID2D1DCRenderTarget,
        path: &str,
        is_dir: bool,
    ) -> Option<ID2D1Bitmap> {
        let key = icon_cache_key(path, is_dir);
        if let Some(bmp) = self.bitmaps.get(&key) {
            return Some(bmp.clone());
        }
        if self.pixels.len() >= MAX_CACHE_ENTRIES {
            self.pixels.clear();
            self.bitmaps.clear();
        }
        let bgra = if let Some(cached) = self.pixels.get(&key) {
            cached.as_ref()?.clone()
        } else {
            let loaded = extract_shell_icon_bgra(path, is_dir);
            self.pixels.insert(key.clone(), loaded.clone());
            loaded?
        };
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let bmp = unsafe {
            rt.CreateBitmap(
                D2D_SIZE_U {
                    width: ICON_PX,
                    height: ICON_PX,
                },
                Some(bgra.as_ptr().cast()),
                ICON_PX * 4,
                &props,
            )
            .ok()?
        };
        self.bitmaps.insert(key, bmp.clone());
        Some(bmp)
    }
}

fn file_extension_lower(path: &str) -> String {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default()
}

fn icon_cache_key(path: &str, is_dir: bool) -> String {
    if is_dir {
        return "__folder__".to_string();
    }
    let ext = file_extension_lower(path);
    if matches!(ext.as_str(), "exe" | "lnk" | "ico" | "url" | "msi") {
        path.to_lowercase()
    } else if ext.is_empty() {
        "__file__".to_string()
    } else {
        format!(".{ext}")
    }
}

fn extract_shell_icon_bgra(path: &str, is_dir: bool) -> Option<Vec<u8>> {
    let ext = file_extension_lower(path);
    let per_file = !is_dir && matches!(ext.as_str(), "exe" | "lnk" | "ico" | "url" | "msi");

    let mut sfi = SHFILEINFOW::default();
    let mut hicon = unsafe {
        if per_file {
            let w: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
            let res = SHGetFileInfoW(
                PCWSTR(w.as_ptr()),
                FILE_ATTRIBUTE_NORMAL,
                Some(&mut sfi),
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_LARGEICON,
            );
            if res != 0 && !sfi.hIcon.is_invalid() {
                sfi.hIcon
            } else {
                HICON::default()
            }
        } else {
            HICON::default()
        }
    };

    if hicon.is_invalid() {
        let synth = if is_dir {
            "folder".to_string()
        } else if ext.is_empty() {
            "file".to_string()
        } else {
            format!("file.{ext}")
        };
        let w: Vec<u16> = synth.encode_utf16().chain(std::iter::once(0)).collect();
        let attr = if is_dir {
            FILE_ATTRIBUTE_DIRECTORY
        } else {
            FILE_ATTRIBUTE_NORMAL
        };
        sfi = SHFILEINFOW::default();
        let res = unsafe {
            SHGetFileInfoW(
                PCWSTR(w.as_ptr()),
                attr,
                Some(&mut sfi),
                size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES,
            )
        };
        if res != 0 && !sfi.hIcon.is_invalid() {
            hicon = sfi.hIcon;
        }
    }

    if hicon.is_invalid() {
        return None;
    }

    let bgra = rasterize_hicon_premultiplied(hicon, ICON_PX);
    unsafe {
        let _ = DestroyIcon(hicon);
    }
    bgra
}

fn rasterize_hicon_premultiplied(hicon: HICON, size: u32) -> Option<Vec<u8>> {
    unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(screen_dc);
        let _ = ReleaseDC(None, screen_dc);
        if mem_dc.is_invalid() {
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size as i32,
                biHeight: -(size as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = null_mut();
        let Ok(bmp) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem_dc);
            return None;
        };
        if bmp.is_invalid() || bits.is_null() {
            if !bmp.is_invalid() {
                let _ = DeleteObject(bmp);
            }
            let _ = DeleteDC(mem_dc);
            return None;
        }
        let old = SelectObject(mem_dc, bmp);
        let byte_len = (size * size * 4) as usize;
        let slice = std::slice::from_raw_parts_mut(bits.cast::<u8>(), byte_len);
        slice.fill(0);

        let _ = DrawIconEx(
            mem_dc,
            0,
            0,
            hicon,
            size as i32,
            size as i32,
            0,
            None,
            DI_NORMAL,
        );

        let mut out = slice.to_vec();
        let _ = SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem_dc);

        // `DrawIconEx(..., DI_NORMAL)` onto a zeroed 32-bit DIB already blends modern 32-bit icons
        // as premultiplied BGRA (only clamp channels <= alpha). For legacy zero-alpha icons, mark
        // drawn non-black pixels opaque.
        let any_alpha = out.chunks_exact(4).any(|p| p[3] != 0);
        if any_alpha {
            for px in out.chunks_exact_mut(4) {
                let a = px[3];
                if px[0] > a {
                    px[0] = a;
                }
                if px[1] > a {
                    px[1] = a;
                }
                if px[2] > a {
                    px[2] = a;
                }
            }
        } else {
            for px in out.chunks_exact_mut(4) {
                if px[0] != 0 || px[1] != 0 || px[2] != 0 {
                    px[3] = 255;
                }
            }
        }
        Some(out)
    }
}
