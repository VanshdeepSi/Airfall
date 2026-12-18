//! Local zero-network Windows WinRT OCR (`Windows.Media.Ocr`) over raw BGRA frames.

use std::time::Instant;

use serde::Serialize;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;

use crate::frame::{self, Bgra};

#[derive(Debug, Clone, Serialize)]
pub struct OcrLineRect {
    pub text: String,
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct OcrOutput {
    pub text: String,
    pub lines: Vec<OcrLineRect>,
    pub width: u32,
    pub height: u32,
    pub origin_x: i32,
    pub origin_y: i32,
    pub ms: f64,
}

/// Run local Windows WinRT OCR on a BGRA image (optionally cropped to `[x, y, w, h]`).
pub fn recognize_bgra(src: &Bgra, rect: Option<[u32; 4]>) -> Result<OcrOutput, String> {
    let t0 = Instant::now();
    let owned_crop;
    let img = if let Some([rx, ry, rw, rh]) = rect {
        owned_crop = frame::crop(src, [0.0, 0.0], [rx as f64, ry as f64, rw as f64, rh as f64])?;
        &owned_crop
    } else {
        src
    };
    if img.width == 0 || img.height == 0 {
        return Err("ocr: empty image".into());
    }
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| format!("ocr: TryCreateFromUserProfileLanguages: {e}"))?;

    let writer = DataWriter::new().map_err(|e| format!("ocr: DataWriter: {e}"))?;
    writer
        .WriteBytes(&img.data)
        .map_err(|e| format!("ocr: WriteBytes: {e}"))?;
    let buffer = writer.DetachBuffer().map_err(|e| format!("ocr: DetachBuffer: {e}"))?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        img.width as i32,
        img.height as i32,
        BitmapAlphaMode::Premultiplied,
    )
    .map_err(|e| format!("ocr: SoftwareBitmap: {e}"))?;

    let res = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| format!("ocr: RecognizeAsync: {e}"))?
        .join()
        .map_err(|e| format!("ocr: RecognizeAsync.join: {e}"))?;

    let full_text = res
        .Text()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    let mut lines = Vec::new();
    if let Ok(iv_lines) = res.Lines()
        && let Ok(count) = iv_lines.Size()
    {
        for i in 0..count {
            let Ok(line) = iv_lines.GetAt(i) else {
                continue;
            };
            let line_text = line.Text().map(|s| s.to_string_lossy()).unwrap_or_default();
            if line_text.trim().is_empty() {
                continue;
            }
            let (mut min_x, mut min_y, mut max_x, mut max_y) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
            if let Ok(words) = line.Words()
                && let Ok(wc) = words.Size()
            {
                for wi in 0..wc {
                    if let Ok(word) = words.GetAt(wi)
                        && let Ok(r) = word.BoundingRect()
                    {
                        min_x = min_x.min(r.X.floor() as i64);
                        min_y = min_y.min(r.Y.floor() as i64);
                        max_x = max_x.max((r.X + r.Width).ceil() as i64);
                        max_y = max_y.max((r.Y + r.Height).ceil() as i64);
                    }
                }
            }
            if min_x < max_x && min_y < max_y {
                lines.push(OcrLineRect {
                    text: line_text,
                    x: min_x,
                    y: min_y,
                    w: max_x - min_x,
                    h: max_y - min_y,
                });
            } else {
                lines.push(OcrLineRect {
                    text: line_text,
                    x: 0,
                    y: 0,
                    w: 0,
                    h: 0,
                });
            }
        }
    }
    let ms = (t0.elapsed().as_secs_f64() * 100.0).round() / 100.0;
    Ok(OcrOutput {
        text: full_text,
        lines,
        width: img.width,
        height: img.height,
        origin_x: rect.map_or(0, |r| r[0] as i32),
        origin_y: rect.map_or(0, |r| r[1] as i32),
        ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, CreateFontW, DIB_RGB_COLORS,
        DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, FillRect, GetStockObject,
        SelectObject, SetBkMode, SetTextColor, TRANSPARENT, WHITE_BRUSH,
    };
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    use windows::core::w;

    #[test]
    fn ocr_recognizes_high_contrast_synthetic_bitmap() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let w_px = 460i32;
            let h_px = 110i32;
            let hdc = CreateCompatibleDC(None);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w_px,
                    biHeight: -h_px,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbmp = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old_bmp = SelectObject(hdc, hbmp.into());
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: w_px,
                bottom: h_px,
            };
            let white = GetStockObject(WHITE_BRUSH);
            FillRect(hdc, &rc, windows::Win32::Graphics::Gdi::HBRUSH(white.0));
            use windows::Win32::Graphics::Gdi::{FONT_CHARSET, FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY};
            let font = CreateFontW(
                42,
                0,
                0,
                0,
                700,
                0,
                0,
                0,
                FONT_CHARSET(1),
                FONT_OUTPUT_PRECISION(0),
                FONT_CLIP_PRECISION(0),
                FONT_QUALITY(0),
                0,
                w!("Segoe UI"),
            );
            let old_font = SelectObject(hdc, font.into());
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, windows::Win32::Foundation::COLORREF(0x00000000));
            let mut wide: Vec<u16> = "AIRFALL OCR 2026".encode_utf16().collect();
            let _ = DrawTextW(hdc, &mut wide, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            let len = (w_px as usize) * (h_px as usize) * 4;
            let mut data = vec![0u8; len];
            std::ptr::copy_nonoverlapping(bits as *const u8, data.as_mut_ptr(), len);
            for px in data.chunks_exact_mut(4) {
                px[3] = 255;
            }
            let _ = SelectObject(hdc, old_font);
            let _ = DeleteObject(font.into());
            let _ = SelectObject(hdc, old_bmp);
            let _ = DeleteObject(hbmp.into());
            let _ = DeleteDC(hdc);

            let bgra = Bgra {
                width: w_px as u32,
                height: h_px as u32,
                data,
            };
            let out = recognize_bgra(&bgra, None).expect("WinRT OCR failed");
            assert!(
                out.text.to_ascii_uppercase().contains("AIRFALL"),
                "unexpected OCR text: {:?}",
                out.text
            );
            assert!(out.ms < 1000.0, "OCR took too long: {} ms", out.ms);
        }
    }
}
