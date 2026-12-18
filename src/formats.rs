use std::io::{Read, Seek, SeekFrom};

use resvg::{tiny_skia, usvg};
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

use crate::psd::{self, DecodedImage};

const MAX_READ_BYTES: usize = 64 * 1024 * 1024; // 64 MiB safety cap for full-file formats

pub fn extract_thumbnail<R: Read + Seek>(
    reader: &mut R,
    target_cx: u32,
) -> Result<DecodedImage, String> {
    let mut header = [0u8; 512];
    let n = reader.read(&mut header).map_err(|e| e.to_string())?;
    let head = &header[..n];
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;

    // 1. PSD / PSB ("8BPS")
    if head.starts_with(b"8BPS") {
        return psd::extract_psd_thumbnail(reader);
    }

    // 2. PDF / Modern Adobe Illustrator (.ai) ("%PDF-")
    if head.starts_with(b"%PDF-") {
        return Err("PDF/AI handled via WinRT stream".into());
    }

    // Read full stream for JPEG / SVG / TGA / HDR / QOI / WebP
    let mut data = Vec::new();
    reader
        .take(MAX_READ_BYTES as u64)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;

    // 2b. JPEG (FF D8 FF)
    if head.len() >= 3 && head[0] == 0xFF && head[1] == 0xD8 && head[2] == 0xFF {
        return decode_jpeg(&data);
    }

    // 3. SVG / SVGZ
    if head.starts_with(&[0x1f, 0x8b]) || looks_like_svg(head) {
        return decode_svg(&data, target_cx);
    }

    // 4. QOI ("qoif")
    if head.starts_with(b"qoif") {
        return decode_with_image(&data, image::ImageFormat::Qoi);
    }

    // 5. WebP ("RIFF....WEBP")
    if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return decode_with_image(&data, image::ImageFormat::WebP);
    }

    // 6. Radiance HDR ("#?RADIANCE" or "#?RGBE")
    if head.starts_with(b"#?RADIANCE") || head.starts_with(b"#?RGBE") {
        return decode_with_image(&data, image::ImageFormat::Hdr);
    }

    // 7. TGA (fallback, including TRUEVISION-XFILE footer or valid header)
    if let Ok(img) = decode_with_image(&data, image::ImageFormat::Tga) {
        return Ok(img);
    }

    Err("Unsupported or unrecognized image format".into())
}

fn decode_jpeg(data: &[u8]) -> Result<DecodedImage, String> {
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::BGRA);
    let mut decoder = JpegDecoder::new_with_options(data, options);
    let bgra = decoder
        .decode()
        .map_err(|e| format!("JPEG decode error: {e:?}"))?;
    let info = decoder.info().ok_or("Missing JPEG info")?;
    Ok(DecodedImage {
        width: info.width as u32,
        height: info.height as u32,
        bgra,
        has_alpha: false,
    })
}

fn looks_like_svg(head: &[u8]) -> bool {
    let s = String::from_utf8_lossy(head);
    let trimmed = s.trim_start_matches('\u{feff}').trim_start();
    trimmed.starts_with("<svg")
        || trimmed.starts_with("<?xml")
        || trimmed.starts_with("<!DOCTYPE svg")
        || (trimmed.starts_with("<!--") && s.contains("<svg"))
}

fn decode_svg(data: &[u8], target_cx: u32) -> Result<DecodedImage, String> {
    let opt = usvg::Options::default();
    let tree = usvg::Tree::from_data(data, &opt).map_err(|e| format!("SVG parse error: {e}"))?;

    let size = tree.size();
    let src_w = size.width().max(1.0);
    let src_h = size.height().max(1.0);

    let max_dim = target_cx.clamp(64, 512) as f32;
    let scale = (max_dim / src_w.max(src_h)).min(4.0);
    let out_w = (src_w * scale).round().max(1.0) as u32;
    let out_h = (src_h * scale).round().max(1.0) as u32;

    let mut pixmap = tiny_skia::Pixmap::new(out_w, out_h).ok_or("Pixmap alloc failed")?;
    let transform = tiny_skia::Transform::from_scale(
        out_w as f32 / src_w,
        out_h as f32 / src_h,
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    // tiny_skia outputs premultiplied RGBA; convert to BGRA for Windows HBITMAP
    let mut bgra = pixmap.take();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }

    Ok(DecodedImage {
        width: out_w,
        height: out_h,
        bgra,
        has_alpha: true,
    })
}

fn decode_with_image(data: &[u8], fmt: image::ImageFormat) -> Result<DecodedImage, String> {
    let dyn_img = image::load_from_memory_with_format(data, fmt)
        .map_err(|e| format!("Image decode error: {e}"))?;

    let rgba = dyn_img.to_rgba8();
    let width = rgba.width();
    let height = rgba.height();
    let mut bgra = rgba.into_raw();

    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }

    Ok(DecodedImage {
        width,
        height,
        bgra,
        has_alpha: fmt != image::ImageFormat::Hdr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn renders_simple_svg() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50"><rect width="100" height="50" fill="red"/></svg>"#;
        let mut cur = Cursor::new(svg.as_slice());
        let img = extract_thumbnail(&mut cur, 128).expect("should render SVG");
        assert_eq!(img.width, 128);
        assert_eq!(img.height, 64);
        assert_eq!(img.bgra.len(), (128 * 64 * 4) as usize);
        // Red in BGRA = [0, 0, 255, 255]
        assert_eq!(&img.bgra[0..4], &[0, 0, 255, 255]);
    }
}
