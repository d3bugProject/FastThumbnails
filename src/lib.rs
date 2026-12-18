mod formats;
mod pdf;
mod psd;

use std::ffi::c_void;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::mem::size_of;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use windows::core::{implement, IUnknown, Interface, Result, GUID, HRESULT};
use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, S_FALSE, S_OK,
};
use windows::Win32::Graphics::Gdi::{
    CreateDIBSection, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows::Win32::System::Com::{
    IClassFactory, IClassFactory_Impl, IStream, STREAM_SEEK_CUR, STREAM_SEEK_END, STREAM_SEEK_SET,
};
use windows::Win32::UI::Shell::PropertiesSystem::{
    IInitializeWithStream, IInitializeWithStream_Impl,
};
use windows::Win32::UI::Shell::{
    IThumbnailProvider, IThumbnailProvider_Impl, WTSAT_ARGB, WTSAT_RGB, WTS_ALPHATYPE,
};

/// Unique CLSID for the Rust PSD Thumbnail Provider
pub const CLSID_PSD_THUMBNAIL: GUID = GUID::from_u128(0x7e4d3a91_5c2b_4f8e_9a10_3c6d8e2f1b47);

static DLL_REF_COUNT: AtomicUsize = AtomicUsize::new(0);

pub(crate) struct ComStream(pub(crate) IStream);

impl Read for ComStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut bytes_read: u32 = 0;
        let to_read = buf.len().min(u32::MAX as usize) as u32;
        let hr = unsafe { self.0.Read(buf.as_mut_ptr() as *mut c_void, to_read, Some(&mut bytes_read)) };
        if hr.is_err() {
            return Err(std::io::Error::other(format!("IStream::Read failed: {hr:?}")));
        }
        Ok(bytes_read as usize)
    }
}

impl Seek for ComStream {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let (offset, origin) = match pos {
            SeekFrom::Start(n) => (n as i64, STREAM_SEEK_SET),
            SeekFrom::Current(n) => (n, STREAM_SEEK_CUR),
            SeekFrom::End(n) => (n, STREAM_SEEK_END),
        };
        let mut new_pos: u64 = 0;
        unsafe {
            self.0
                .Seek(offset, origin, Some(&mut new_pos))
                .map_err(|e| std::io::Error::other(format!("IStream::Seek failed: {e:?}")))?;
        }
        Ok(new_pos)
    }
}

#[implement(IThumbnailProvider, IInitializeWithStream)]
struct PsdThumbnailProvider {
    stream: Mutex<Option<IStream>>,
}

impl PsdThumbnailProvider {
    fn new() -> Self {
        DLL_REF_COUNT.fetch_add(1, Ordering::Relaxed);
        Self {
            stream: Mutex::new(None),
        }
    }
}

impl Drop for PsdThumbnailProvider {
    fn drop(&mut self) {
        DLL_REF_COUNT.fetch_sub(1, Ordering::Relaxed);
    }
}

impl IInitializeWithStream_Impl for PsdThumbnailProvider_Impl {
    fn Initialize(&self, pstream: Option<&IStream>, _grfmode: u32) -> Result<()> {
        let stream = pstream.ok_or(E_INVALIDARG)?.clone();
        let mut guard = self.stream.lock().map_err(|_| E_FAIL)?;
        *guard = Some(stream);
        Ok(())
    }
}

impl IThumbnailProvider_Impl for PsdThumbnailProvider_Impl {
    fn GetThumbnail(
        &self,
        cx: u32,
        phbmp: *mut HBITMAP,
        pdwalpha: *mut WTS_ALPHATYPE,
    ) -> Result<()> {
        if phbmp.is_null() || pdwalpha.is_null() {
            return Err(E_POINTER.into());
        }

        let stream = {
            let guard = self.stream.lock().map_err(|_| E_FAIL)?;
            guard.as_ref().ok_or(E_FAIL)?.clone()
        };

        let mut reader = BufReader::with_capacity(64 * 1024, ComStream(stream.clone()));
        reader.seek(SeekFrom::Start(0)).map_err(|_| E_FAIL)?;

        let mut magic = [0u8; 5];
        let is_pdf = reader.read_exact(&mut magic).is_ok() && &magic == b"%PDF-";
        reader.seek(SeekFrom::Start(0)).map_err(|_| E_FAIL)?;

        let img = if is_pdf {
            drop(reader);
            let _ = unsafe { stream.Seek(0, STREAM_SEEK_SET, None) };
            pdf::render_pdf_thumbnail(&stream, cx).map_err(|_| E_FAIL)?
        } else {
            formats::extract_thumbnail(&mut reader, cx).map_err(|_| E_FAIL)?
        };
        if img.width == 0 || img.height == 0 || img.bgra.len() != (img.width as usize) * (img.height as usize) * 4 {
            return Err(E_FAIL.into());
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: img.width as i32,
                biHeight: -(img.height as i32), // Top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut c_void = std::ptr::null_mut();
        let hbmp = unsafe {
            CreateDIBSection(HDC::default(), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        }
        .map_err(|_| E_FAIL)?;

        if hbmp.is_invalid() || bits.is_null() {
            return Err(E_FAIL.into());
        }

        unsafe {
            std::ptr::copy_nonoverlapping(img.bgra.as_ptr(), bits as *mut u8, img.bgra.len());
            *phbmp = hbmp;
            *pdwalpha = if img.has_alpha { WTSAT_ARGB } else { WTSAT_RGB };
        }

        Ok(())
    }
}

#[implement(IClassFactory)]
struct ClassFactory;

impl ClassFactory {
    fn new() -> Self {
        DLL_REF_COUNT.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for ClassFactory {
    fn drop(&mut self) {
        DLL_REF_COUNT.fetch_sub(1, Ordering::Relaxed);
    }
}

impl IClassFactory_Impl for ClassFactory_Impl {
    fn CreateInstance(
        &self,
        punkouter: Option<&IUnknown>,
        riid: *const GUID,
        ppvobject: *mut *mut c_void,
    ) -> Result<()> {
        if ppvobject.is_null() || riid.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { *ppvobject = std::ptr::null_mut() };

        if punkouter.is_some() {
            return Err(E_NOINTERFACE.into());
        }

        let provider: IUnknown = PsdThumbnailProvider::new().into();
        let hr = unsafe { provider.query(&*riid, ppvobject) };
        hr.ok()
    }

    fn LockServer(&self, flock: windows::Win32::Foundation::BOOL) -> Result<()> {
        if flock.as_bool() {
            DLL_REF_COUNT.fetch_add(1, Ordering::Relaxed);
        } else {
            DLL_REF_COUNT.fetch_sub(1, Ordering::Relaxed);
        }
        Ok(())
    }
}

#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    *ppv = std::ptr::null_mut();

    if *rclsid != CLSID_PSD_THUMBNAIL {
        return CLASS_E_CLASSNOTAVAILABLE;
    }

    let factory: IClassFactory = ClassFactory::new().into();
    factory.query(&*riid, ppv)
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    if DLL_REF_COUNT.load(Ordering::Relaxed) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}
