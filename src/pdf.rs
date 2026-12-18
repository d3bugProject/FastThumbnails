use std::io::Read;

use windows::core::Interface;
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Storage::Streams::{DataWriter, IRandomAccessStream, InMemoryRandomAccessStream};
use windows::Win32::System::Com::IStream;
use windows::Win32::System::WinRT::{
    CreateStreamOverRandomAccessStream, RoInitialize, RO_INIT_MULTITHREADED,
};

use crate::psd::DecodedImage;
use crate::ComStream;

const MAX_PDF_BYTES: usize = 64 * 1024 * 1024;

/// Renders page 1 of a PDF or PDF-compatible Adobe Illustrator (.ai) stream
/// using Windows's built-in `Windows.Data.Pdf` engine on a dedicated MTA thread
/// to avoid STA deadlocks inside Explorer's thumbnail surrogate.
pub fn render_pdf_thumbnail(stream: &IStream, target_cx: u32) -> Result<DecodedImage, String> {
    let mut pdf_bytes = Vec::new();
    ComStream(stream.clone())
        .take(MAX_PDF_BYTES as u64)
        .read_to_end(&mut pdf_bytes)
        .map_err(|e| e.to_string())?;

    let handle = std::thread::spawn(move || render_pdf_bytes_mta(&pdf_bytes, target_cx));
    handle
        .join()
        .map_err(|_| "PDF worker thread panicked".to_string())?
}

fn render_pdf_bytes_mta(pdf_bytes: &[u8], target_cx: u32) -> Result<DecodedImage, String> {
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };

    let input_ras = InMemoryRandomAccessStream::new().map_err(|e| format!("InMemStream: {e:?}"))?;
    {
        let out_stream = input_ras
            .GetOutputStreamAt(0)
            .map_err(|e| format!("GetOutputStreamAt: {e:?}"))?;
        let writer = DataWriter::CreateDataWriter(&out_stream)
            .map_err(|e| format!("CreateDataWriter: {e:?}"))?;
        writer
            .WriteBytes(pdf_bytes)
            .map_err(|e| format!("WriteBytes: {e:?}"))?;
        writer
            .StoreAsync()
            .map_err(|e| format!("StoreAsync: {e:?}"))?
            .get()
            .map_err(|e| format!("StoreAsync::get: {e:?}"))?;
        writer
            .FlushAsync()
            .map_err(|e| format!("FlushAsync: {e:?}"))?
            .get()
            .map_err(|e| format!("FlushAsync::get: {e:?}"))?;
        let _ = writer.DetachStream();
    }

    let input_ras_ref: IRandomAccessStream =
        input_ras.cast().map_err(|e| format!("cast: {e:?}"))?;
    input_ras_ref
        .Seek(0)
        .map_err(|e| format!("Seek(0): {e:?}"))?;

    let doc = PdfDocument::LoadFromStreamAsync(&input_ras_ref)
        .map_err(|e| format!("LoadFromStreamAsync: {e:?}"))?
        .get()
        .map_err(|e| format!("PdfDocument::get: {e:?}"))?;

    if doc.PageCount().unwrap_or(0) == 0 {
        return Err("Empty PDF/AI document".into());
    }

    let page = doc.GetPage(0).map_err(|e| format!("GetPage(0): {e:?}"))?;
    let size = page.Size().map_err(|e| format!("Size: {e:?}"))?;
    let src_w = size.Width.max(1.0);
    let src_h = size.Height.max(1.0);
    let max_dim = target_cx.clamp(64, 512) as f32;
    let scale = max_dim / src_w.max(src_h);
    let out_w = (src_w * scale).round().max(1.0) as u32;
    let out_h = (src_h * scale).round().max(1.0) as u32;

    let options = PdfPageRenderOptions::new().map_err(|e| format!("Options: {e:?}"))?;
    let _ = options.SetDestinationWidth(out_w);
    let _ = options.SetDestinationHeight(out_h);

    let mem_ras = InMemoryRandomAccessStream::new().map_err(|e| format!("InMemStream: {e:?}"))?;
    let mem_stream_ref: IRandomAccessStream =
        mem_ras.cast().map_err(|e| format!("cast: {e:?}"))?;

    page.RenderWithOptionsToStreamAsync(&mem_stream_ref, &options)
        .map_err(|e| format!("RenderWithOptionsToStreamAsync: {e:?}"))?
        .get()
        .map_err(|e| format!("Render::get: {e:?}"))?;

    let com_out: IStream = unsafe {
        CreateStreamOverRandomAccessStream(&mem_stream_ref)
            .map_err(|e| format!("CreateStreamOverRandomAccessStream: {e:?}"))?
    };

    let mut reader = ComStream(com_out);
    let _ = unsafe { reader.0.Seek(0, windows::Win32::System::Com::STREAM_SEEK_SET, None) };
    let mut png_bytes = Vec::new();
    reader.read_to_end(&mut png_bytes).map_err(|e| e.to_string())?;

    let dyn_img = image::load_from_memory_with_format(&png_bytes, image::ImageFormat::Png)
        .map_err(|e| format!("PNG decode: {e}"))?;
    let rgba = dyn_img.to_rgba8();
    let w = rgba.width();
    let h = rgba.height();
    let mut bgra = rgba.into_raw();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }

    Ok(DecodedImage {
        width: w,
        height: h,
        bgra,
        has_alpha: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Shell::SHCreateMemStream;

    #[test]
    fn renders_minimal_pdf() {
        let pdf: &[u8] = b"%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n3 0 obj<</Type/Page/MediaBox[0 0 100 100]/Parent 2 0 R/Resources<<>>>>endobj\nxref\n0 4\n0000000000 65535 f \n0000000009 00000 n \n0000000058 00000 n \n0000000115 00000 n \ntrailer<</Size 4/Root 1 0 R>>\nstartxref\n202\n%%EOF";
        let stream = unsafe { SHCreateMemStream(Some(pdf)) }.expect("SHCreateMemStream");
        let img = render_pdf_thumbnail(&stream, 128).expect("render_pdf_thumbnail failed");
        assert!(img.width > 0 && img.height > 0);
    }
}
