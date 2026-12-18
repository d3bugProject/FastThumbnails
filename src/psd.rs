use std::io::{Read, Seek, SeekFrom};
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

#[derive(Debug)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    /// BGRA pixels (4 bytes per pixel, top-down)
    pub bgra: Vec<u8>,
    pub has_alpha: bool,
}

fn read_exact_arr<R: Read, const N: usize>(r: &mut R) -> std::io::Result<[u8; N]> {
    let mut buf = [0u8; N];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

fn read_u16_be<R: Read>(r: &mut R) -> std::io::Result<u16> {
    Ok(u16::from_be_bytes(read_exact_arr::<R, 2>(r)?))
}

fn read_u32_be<R: Read>(r: &mut R) -> std::io::Result<u32> {
    Ok(u32::from_be_bytes(read_exact_arr::<R, 4>(r)?))
}

fn read_u64_be<R: Read>(r: &mut R) -> std::io::Result<u64> {
    Ok(u64::from_be_bytes(read_exact_arr::<R, 8>(r)?))
}

/// Fast PSD/PSB thumbnail extractor.
/// Reads only the header and Image Resources section to extract the embedded
/// JPEG thumbnail (resource 1036 / 1033) in milliseconds without loading layers.
/// Falls back to the flattened composite image (seeking over layers) if needed.
pub fn extract_psd_thumbnail<R: Read + Seek>(reader: &mut R) -> Result<DecodedImage, String> {
    // 1. Header (26 bytes)
    let sig = read_exact_arr::<R, 4>(reader).map_err(|e| e.to_string())?;
    if &sig != b"8BPS" {
        return Err("Not a PSD file".into());
    }

    let version = read_u16_be(reader).map_err(|e| e.to_string())?;
    if version != 1 && version != 2 {
        return Err("Unsupported PSD version".into());
    }

    // Skip 6 reserved bytes
    reader.seek(SeekFrom::Current(6)).map_err(|e| e.to_string())?;

    let channels = read_u16_be(reader).map_err(|e| e.to_string())?;
    let doc_height = read_u32_be(reader).map_err(|e| e.to_string())?;
    let doc_width = read_u32_be(reader).map_err(|e| e.to_string())?;
    let depth = read_u16_be(reader).map_err(|e| e.to_string())?;
    let color_mode = read_u16_be(reader).map_err(|e| e.to_string())?;

    // 2. Color Mode Data Section
    let color_mode_len = read_u32_be(reader).map_err(|e| e.to_string())?;
    if color_mode_len > 0 {
        reader
            .seek(SeekFrom::Current(color_mode_len as i64))
            .map_err(|e| e.to_string())?;
    }

    // 3. Image Resources Section
    let resources_len = read_u32_be(reader).map_err(|e| e.to_string())?;
    let resources_start = reader.stream_position().map_err(|e| e.to_string())?;
    let resources_end = resources_start + resources_len as u64;

    let mut fallback_1033: Option<Vec<u8>> = None;

    while reader.stream_position().map_err(|e| e.to_string())? + 12 <= resources_end {
        let res_sig = match read_exact_arr::<R, 4>(reader) {
            Ok(s) => s,
            Err(_) => break,
        };
        if &res_sig != b"8BIM" {
            break;
        }

        let res_id = read_u16_be(reader).map_err(|e| e.to_string())?;

        // Pascal string name (1 byte length + chars, padded to even total length)
        let name_len = read_exact_arr::<R, 1>(reader).map_err(|e| e.to_string())?[0] as u64;
        let name_pad = if (1 + name_len) % 2 != 0 { 1 } else { 0 };
        if name_len + name_pad > 0 {
            reader
                .seek(SeekFrom::Current((name_len + name_pad) as i64))
                .map_err(|e| e.to_string())?;
        }

        let data_len = read_u32_be(reader).map_err(|e| e.to_string())? as u64;
        let padded_len = data_len + (data_len % 2);

        if (res_id == 1036 || res_id == 1033) && data_len > 28 && data_len < 16 * 1024 * 1024 {
            let mut buf = vec![0u8; data_len as usize];
            reader.read_exact(&mut buf).map_err(|e| e.to_string())?;
            if data_len % 2 != 0 {
                let _ = reader.seek(SeekFrom::Current(1));
            }
            if res_id == 1036 {
                if let Ok(img) = decode_thumbnail_resource(&buf, false) {
                    return Ok(img);
                }
            } else {
                fallback_1033 = Some(buf);
            }
        } else {
            reader
                .seek(SeekFrom::Current(padded_len as i64))
                .map_err(|e| e.to_string())?;
        }
    }

    if let Some(buf) = fallback_1033 {
        if let Ok(img) = decode_thumbnail_resource(&buf, true) {
            return Ok(img);
        }
    }

    // 4. Fallback: seek directly to Image Data section (skipping Layer & Mask Info)
    reader
        .seek(SeekFrom::Start(resources_end))
        .map_err(|e| e.to_string())?;

    let layer_len: u64 = if version == 1 {
        read_u32_be(reader).map_err(|e| e.to_string())? as u64
    } else {
        read_u64_be(reader).map_err(|e| e.to_string())?
    };

    reader
        .seek(SeekFrom::Current(layer_len as i64))
        .map_err(|e| e.to_string())?;

    decode_composite_image(reader, doc_width, doc_height, channels, depth, color_mode)
}

fn decode_thumbnail_resource(buf: &[u8], bgr_order: bool) -> Result<DecodedImage, String> {
    if buf.len() <= 28 {
        return Err("Thumbnail resource too small".into());
    }

    let format = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
    let width = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let height = u32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]);
    let payload = &buf[28..];

    if format == 1 {
        // JPEG thumbnail
        let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::BGRA);
        let mut decoder = JpegDecoder::new_with_options(payload, options);
        let pixels = decoder.decode().map_err(|e| format!("JPEG decode error: {e:?}"))?;
        let info = decoder.info().ok_or("Missing JPEG info")?;

        let mut bgra = pixels;
        if bgr_order {
            // Resource 1033 stores BGR instead of RGB, so swap B and R
            for chunk in bgra.chunks_exact_mut(4) {
                chunk.swap(0, 2);
            }
        }

        Ok(DecodedImage {
            width: info.width as u32,
            height: info.height as u32,
            bgra,
            has_alpha: false,
        })
    } else if format == 0 && width > 0 && height > 0 {
        // Raw RGB
        let expected = (width as usize) * (height as usize) * 3;
        if payload.len() < expected {
            return Err("Raw thumbnail truncated".into());
        }
        let mut bgra = Vec::with_capacity((width as usize) * (height as usize) * 4);
        for rgb in payload[..expected].chunks_exact(3) {
            if bgr_order {
                bgra.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            } else {
                bgra.extend_from_slice(&[rgb[2], rgb[1], rgb[0], 255]);
            }
        }
        Ok(DecodedImage {
            width,
            height,
            bgra,
            has_alpha: false,
        })
    } else {
        Err("Unsupported thumbnail format".into())
    }
}

/// Fast fallback for PSDs saved without an embedded thumbnail resource.
/// Supports 8-bit RGB (mode 3) and Grayscale (mode 1) with Raw (0) or RLE (1) compression,
/// downsampling large documents on the fly to max 512px.
fn decode_composite_image<R: Read>(
    reader: &mut R,
    width: u32,
    height: u32,
    channels: u16,
    depth: u16,
    color_mode: u16,
) -> Result<DecodedImage, String> {
    if depth != 8 || (color_mode != 3 && color_mode != 1) {
        return Err("Composite fallback only supports 8-bit RGB or Grayscale".into());
    }
    if width == 0 || height == 0 || width > 30000 || height > 30000 {
        return Err("Invalid dimensions".into());
    }

    let compression = read_u16_be(reader).map_err(|e| e.to_string())?;
    if compression != 0 && compression != 1 {
        return Err("Unsupported composite compression".into());
    }

    let w = width as usize;
    let h = height as usize;
    let ch = channels as usize;
    let needed_ch = if color_mode == 1 { 1 } else { ch.min(4) };

    // Downsample step so huge canvases stay fast and light in memory
    let max_dim = w.max(h);
    let step = (max_dim / 512).max(1);
    let out_w = (w + step - 1) / step;
    let out_h = (h + step - 1) / step;

    let mut row_byte_counts = Vec::new();
    if compression == 1 {
        let total_rows = h * ch;
        row_byte_counts.reserve(total_rows);
        for _ in 0..total_rows {
            row_byte_counts.push(read_u16_be(reader).map_err(|e| e.to_string())? as usize);
        }
    }

    let mut out_channels = vec![vec![255u8; out_w * out_h]; needed_ch];
    let mut row_buf = vec![0u8; w];
    let mut rle_buf = Vec::new();

    for c in 0..needed_ch {
        for y in 0..h {
            let keep_row = y % step == 0;
            if compression == 0 {
                if keep_row {
                    reader.read_exact(&mut row_buf).map_err(|e| e.to_string())?;
                } else {
                    std::io::copy(&mut reader.take(w as u64), &mut std::io::sink())
                        .map_err(|e| e.to_string())?;
                }
            } else {
                let count = row_byte_counts[c * h + y];
                rle_buf.resize(count, 0);
                reader.read_exact(&mut rle_buf).map_err(|e| e.to_string())?;
                if keep_row {
                    decode_packbits(&rle_buf, &mut row_buf)?;
                }
            }

            if keep_row {
                let oy = y / step;
                let dst = &mut out_channels[c][oy * out_w..(oy + 1) * out_w];
                for ox in 0..out_w {
                    dst[ox] = row_buf[ox * step];
                }
            }
        }
    }

    let mut bgra = Vec::with_capacity(out_w * out_h * 4);
    let has_alpha = color_mode == 3 && needed_ch >= 4;
    for i in 0..(out_w * out_h) {
        if color_mode == 1 {
            let g = out_channels[0][i];
            bgra.extend_from_slice(&[g, g, g, 255]);
        } else {
            let r = out_channels[0][i];
            let g = out_channels[1][i];
            let b = out_channels[2][i];
            let a = if has_alpha { out_channels[3][i] } else { 255 };
            bgra.extend_from_slice(&[b, g, r, a]);
        }
    }

    Ok(DecodedImage {
        width: out_w as u32,
        height: out_h as u32,
        bgra,
        has_alpha,
    })
}

fn decode_packbits(src: &[u8], dst: &mut [u8]) -> Result<(), String> {
    let mut si = 0;
    let mut di = 0;
    while si < src.len() && di < dst.len() {
        let n = src[si] as i8;
        si += 1;
        if n >= 0 {
            let count = (n as usize) + 1;
            let end_s = (si + count).min(src.len());
            let copy_len = (end_s - si).min(dst.len() - di);
            dst[di..di + copy_len].copy_from_slice(&src[si..si + copy_len]);
            si += count;
            di += copy_len;
        } else if n != -128 {
            let count = ((-n) as usize) + 1;
            if si >= src.len() {
                break;
            }
            let val = src[si];
            si += 1;
            let fill_len = count.min(dst.len() - di);
            dst[di..di + fill_len].fill(val);
            di += fill_len;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn rejects_non_psd() {
        let mut cur = Cursor::new(b"NOTAPSD");
        assert!(extract_psd_thumbnail(&mut cur).is_err());
    }
}
