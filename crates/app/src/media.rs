//! 多媒體（Windows 內建、零額外相依）：
//! - 音樂標籤：Windows 屬性系統（IPropertyStore）；封面用 Shell 縮圖。
//! - 播放：MCI（winmm），檔案格式取決於系統解碼器（mp3/wav/wma/m4a/flac…）。
//! - PDF 第一頁：Windows.Data.Pdf（WinRT）。
use std::path::Path;

pub struct PdfPage {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
    pub pages: u32,
}

#[cfg(windows)]
mod imp {
    use super::PdfPage;
    use std::path::Path;
    use std::sync::atomic::{AtomicU32, Ordering};
    use windows::core::{HSTRING, PCWSTR, PROPVARIANT};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Media::Multimedia::mciSendStringW;
    use windows::Win32::Storage::EnhancedStorage::*;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::System::Com::StructuredStorage::{PropVariantToStringAlloc, PropVariantToUInt64};
    use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreFromParsingName, GPS_DEFAULT, PROPERTYKEY};

    fn prop_str(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<String> {
        unsafe {
            let v: PROPVARIANT = store.GetValue(key).ok()?;
            if v.is_empty() {
                return None;
            }
            let p = PropVariantToStringAlloc(&v).ok()?;
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const _));
            s.filter(|s| !s.trim().is_empty())
        }
    }
    fn prop_u64(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<u64> {
        unsafe {
            let v: PROPVARIANT = store.GetValue(key).ok()?;
            if v.is_empty() {
                return None;
            }
            PropVariantToUInt64(&v).ok()
        }
    }

    pub fn audio_props(p: &Path) -> Vec<(String, String)> {
        let mut out = vec![];
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
            let w = HSTRING::from(p.as_os_str());
            let store: IPropertyStore = match SHGetPropertyStoreFromParsingName(PCWSTR(w.as_ptr()), None, GPS_DEFAULT) {
                Ok(s) => s,
                Err(_) => return out,
            };
            for (label, key) in [
                ("標題", &PKEY_Title),
                ("演出者", &PKEY_Music_Artist),
                ("專輯", &PKEY_Music_AlbumTitle),
                ("年份", &PKEY_Media_Year),
                ("類型", &PKEY_Music_Genre),
            ] {
                if let Some(s) = prop_str(&store, key) {
                    out.push((label.to_string(), s));
                }
            }
            if let Some(d) = prop_u64(&store, &PKEY_Media_Duration) {
                let secs = d / 10_000_000;
                out.push(("長度".into(), format!("{}:{:02}", secs / 60, secs % 60)));
            }
            if let Some(b) = prop_u64(&store, &PKEY_Audio_EncodingBitrate) {
                out.push(("位元率".into(), format!("{} kbps", b / 1000)));
            }
        }
        out
    }

    fn mci(cmd: &str) -> Result<String, u32> {
        let mut buf = [0u16; 128];
        let w = HSTRING::from(cmd);
        let r = unsafe { mciSendStringW(PCWSTR(w.as_ptr()), Some(&mut buf), HWND::default()) };
        if r != 0 {
            return Err(r);
        }
        let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        Ok(String::from_utf16_lossy(&buf[..n]))
    }

    static NEXT: AtomicU32 = AtomicU32::new(1);

    pub struct Player {
        alias: String,
    }
    impl Player {
        pub fn open(p: &Path) -> Result<Player, String> {
            let alias = format!("fastfm{}", NEXT.fetch_add(1, Ordering::Relaxed));
            let path = p.display().to_string().replace('"', "");
            mci(&format!("open \"{}\" type mpegvideo alias {}", path, alias))
                .map_err(|e| format!("系統無法播放此格式（MCI 錯誤 {}）", e))?;
            let _ = mci(&format!("set {} time format milliseconds", alias));
            Ok(Player { alias })
        }
        pub fn play(&self) {
            let _ = mci(&format!("play {}", self.alias));
        }
        pub fn pause(&self) {
            let _ = mci(&format!("pause {}", self.alias));
        }
        pub fn playing(&self) -> bool {
            mci(&format!("status {} mode", self.alias)).map(|m| m == "playing").unwrap_or(false)
        }
        pub fn position_ms(&self) -> u64 {
            mci(&format!("status {} position", self.alias)).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
        }
        pub fn length_ms(&self) -> u64 {
            mci(&format!("status {} length", self.alias)).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
        }
        pub fn seek(&self, ms: u64, resume: bool) {
            let _ = mci(&format!("seek {} to {}", self.alias, ms));
            if resume {
                self.play();
            }
        }
    }
    impl Drop for Player {
        fn drop(&mut self) {
            let _ = mci(&format!("close {}", self.alias));
        }
    }

    pub fn pdf_first_page(p: &Path, width: u32) -> Result<PdfPage, String> {
        use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
        use windows::Storage::StorageFile;
        use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
        let r: windows::core::Result<PdfPage> = (|| {
            unsafe {
                let _ = windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED);
            }
            let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(p.as_os_str()))?.get()?;
            let doc = PdfDocument::LoadFromFileAsync(&file)?.get()?;
            let pages = doc.PageCount()?;
            let page = doc.GetPage(0)?;
            let stream = InMemoryRandomAccessStream::new()?;
            let opts = PdfPageRenderOptions::new()?;
            opts.SetDestinationWidth(width)?;
            page.RenderWithOptionsToStreamAsync(&stream, &opts)?.get()?;
            let size = stream.Size()?;
            let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
            reader.LoadAsync(size as u32)?.get()?;
            let mut buf = vec![0u8; size as usize];
            reader.ReadBytes(&mut buf)?;
            let img = image::load_from_memory(&buf).map_err(|_| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
            let rgba = img.to_rgba8();
            Ok(PdfPage { w: rgba.width(), h: rgba.height(), rgba: rgba.into_raw(), pages })
        })();
        r.map_err(|e| format!("{}", e.message()))
    }
}

#[cfg(not(windows))]
mod imp {
    use super::PdfPage;
    use std::path::Path;
    pub fn audio_props(_p: &Path) -> Vec<(String, String)> {
        vec![]
    }
    pub struct Player;
    impl Player {
        pub fn open(_p: &Path) -> Result<Player, String> {
            Err("只支援 Windows".into())
        }
        pub fn play(&self) {}
        pub fn pause(&self) {}
        pub fn playing(&self) -> bool {
            false
        }
        pub fn position_ms(&self) -> u64 {
            0
        }
        pub fn length_ms(&self) -> u64 {
            0
        }
        pub fn seek(&self, _ms: u64, _resume: bool) {}
    }
    pub fn pdf_first_page(_p: &Path, _w: u32) -> Result<PdfPage, String> {
        Err("只支援 Windows".into())
    }
}

pub use imp::Player;
pub fn audio_props(p: &Path) -> Vec<(String, String)> {
    imp::audio_props(p)
}
pub fn pdf_first_page(p: &Path, width: u32) -> Result<PdfPage, String> {
    imp::pdf_first_page(p, width)
}
