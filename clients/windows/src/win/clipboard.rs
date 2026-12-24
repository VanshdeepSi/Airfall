//! A short clipboard lease for paste. Only plain text or an empty clipboard may
//! be borrowed. Images, files, HTML, RTF and unknown formats stay with their owner.
use std::time::Duration;
use windows::Win32::{
    Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND},
    System::{
        DataExchange::{
            CloseClipboard, CountClipboardFormats, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
            GetClipboardOwner, GetClipboardSequenceNumber, OpenClipboard, SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
    },
    UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE},
};
use windows::core::w;

const UNICODE: u32 = 13;
fn plain(format: u32) -> bool {
    // CF_TEXT, CF_OEMTEXT, CF_UNICODETEXT, CF_LOCALE
    matches!(format, 1 | 7 | UNICODE | 16)
}

struct Owner(HWND);
impl Owner {
    fn new() -> Option<Self> {
        // EmptyClipboard needs an owning window. This one never takes focus.
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
            .ok()
            .map(Self)
        }
    }
    fn open(&self) -> Option<Open<'_>> {
        for _ in 0..8 {
            if unsafe { OpenClipboard(Some(self.0)) }.is_ok() {
                return Some(Open { _owner: self });
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        None
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

struct Open<'a> {
    _owner: &'a Owner,
}
impl Drop for Open<'_> {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

/// Preallocate the replacement before touching clipboard ownership.
struct Text(HGLOBAL);
impl Text {
    fn new(text: &str) -> Option<Self> {
        if text.contains('\0') {
            return None;
        }
        let data: Vec<u16> = text.encode_utf16().chain([0]).collect();
        unsafe {
            let block = Self(GlobalAlloc(GMEM_MOVEABLE, data.len() * 2).ok()?);
            let dst = GlobalLock(block.0).cast::<u16>();
            if dst.is_null() {
                return None;
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
            let _ = GlobalUnlock(block.0);
            Some(block)
        }
    }
}
impl Drop for Text {
    fn drop(&mut self) {
        let _ = unsafe { GlobalFree(Some(self.0)) };
    }
}

impl Open<'_> {
    fn read(&self) -> Option<String> {
        unsafe {
            let handle = HGLOBAL(GetClipboardData(UNICODE).ok()?.0);
            let n = GlobalSize(handle) / 2;
            if n == 0 || n > 8_388_608 {
                return None;
            }
            let ptr = GlobalLock(handle).cast::<u16>();
            if ptr.is_null() {
                return None;
            }
            let data = std::slice::from_raw_parts(ptr, n);
            let result = data
                .iter()
                .position(|&v| v == 0)
                .and_then(|i| String::from_utf16(&data[..i]).ok());
            let _ = GlobalUnlock(handle);
            result
        }
    }

    fn replace(&self, text: Option<Text>) -> Result<(), &'static str> {
        unsafe {
            EmptyClipboard().map_err(|_| "Windows refused to clear the clipboard")?;
            if let Some(text) = text {
                SetClipboardData(UNICODE, Some(HANDLE(text.0.0))).map_err(|_| "Windows refused clipboard text")?;
                std::mem::forget(text); // Windows now owns the allocation.
            }
        }
        Ok(())
    }

    fn plain_only(&self) -> bool {
        let mut format = 0;
        let count = unsafe { CountClipboardFormats() };
        for _ in 0..count {
            format = unsafe { EnumClipboardFormats(format) };
            if !plain(format) {
                return false;
            }
        }
        count >= 0
    }
}

pub(super) fn read() -> Option<String> {
    Owner::new()?.open()?.read()
}

pub(super) fn restore_if_unchanged(expected: &str, old: &str) -> bool {
    let (Some(owner), Some(text)) = (Owner::new(), Text::new(old)) else {
        return false;
    };
    let Some(open) = owner.open() else { return false };
    open.plain_only() && open.read().as_deref() == Some(expected) && open.replace(Some(text)).is_ok()
}

pub(super) struct Lease {
    owner: Owner,
    previous: Option<Text>,
    sequence: u32,
}

impl Lease {
    pub fn borrow(text: &str) -> Result<Option<Self>, String> {
        let Some(owner) = Owner::new() else { return Ok(None) };
        let Some(open) = owner.open() else { return Ok(None) };
        if !open.plain_only() {
            return Ok(None);
        }
        let previous = if unsafe { CountClipboardFormats() } == 0 {
            None
        } else {
            let Some(saved) = open.read().and_then(|value| Text::new(&value)) else {
                return Ok(None);
            };
            Some(saved)
        };
        let replacement = Text::new(text).ok_or("Could not prepare clipboard text")?;
        if let Err(reason) = open.replace(Some(replacement)) {
            let _ = open.replace(previous);
            return Err(reason.into());
        }
        drop(open);
        // Windows may synthesize additional text formats on CloseClipboard.
        // Bind the post-close sequence to our unique, still-live window.
        let sequence = unsafe { GetClipboardSequenceNumber() };
        if unsafe { GetClipboardOwner() }.ok() != Some(owner.0) {
            return Err("Clipboard changed before paste. Nothing pasted.".into());
        }
        Ok(Some(Self {
            owner,
            previous,
            sequence,
        }))
    }
    pub fn unchanged(&self) -> bool {
        unsafe { GetClipboardSequenceNumber() == self.sequence && GetClipboardOwner().ok() == Some(self.owner.0) }
    }
    pub fn restore(self) -> Result<(), String> {
        let open = self
            .owner
            .open()
            .ok_or("Paste may have completed. Clipboard busy during restore")?;
        // Test under the same lock used for restoration. A newer user copy wins.
        if self.unchanged() {
            open.replace(self.previous)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Run alone. A private Windows station has its own clipboard and desktop.
    #[test]
    #[ignore = "requires a fresh process with permission to create a private window station"]
    fn lease_on_private_station() {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn CreateWindowStationW(name: *const u16, flags: u32, access: u32, attrs: usize) -> usize;
            fn SetProcessWindowStation(station: usize) -> i32;
            fn GetProcessWindowStation() -> usize;
            fn GetUserObjectInformationW(
                handle: usize,
                index: i32,
                value: *mut u16,
                length: u32,
                needed: *mut u32,
            ) -> i32;
            fn CreateDesktopW(
                name: *const u16,
                device: usize,
                mode: usize,
                flags: u32,
                access: u32,
                attrs: usize,
            ) -> usize;
            fn SetThreadDesktop(desktop: usize) -> i32;
        }
        // Use a dedicated child so station/desktop state cannot affect other tests.
        const CHILD: &str = "AIRFALL_PRIVATE_CLIPBOARD_TEST";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .env(CHILD, "1")
                .args([
                    "--ignored",
                    "--exact",
                    "win::clipboard::tests::lease_on_private_station",
                ])
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        unsafe {
            let old = GetProcessWindowStation();
            let station = CreateWindowStationW(std::ptr::null(), 0, 0x000f037f, 0);
            assert_ne!(station, 0);
            // Two handles can identify the same station. Check the object names
            // before using any clipboard API, including on repeat invocations.
            let station_name = |handle| {
                let mut name = [0u16; 256];
                let mut size = 0;
                assert_ne!(
                    GetUserObjectInformationW(handle, 2, name.as_mut_ptr(), 512, &mut size),
                    0
                );
                String::from_utf16_lossy(&name[..size as usize / 2 - 1]).to_lowercase()
            };
            let name = station_name(station);
            assert_ne!(name, "winsta0");
            assert_ne!(name, station_name(old));
            assert_ne!(SetProcessWindowStation(station), 0);
            let desktop = CreateDesktopW(w!("AirfallTest").as_ptr(), 0, 0, 0, 0x000f01ff, 0);
            assert_ne!(desktop, 0);
            assert_ne!(SetThreadDesktop(desktop), 0);
            assert_eq!(GetProcessWindowStation(), station);
        }
        let owner = Owner::new().unwrap();
        // A noninteractive logon station can outlive the previous test process.
        // Only reset a known test fixture on this separate station.
        if unsafe { CountClipboardFormats() } != 0 {
            let open = owner.open().unwrap();
            assert!(open.plain_only() && open.read().as_deref() == Some("new selection"));
            open.replace(None).unwrap();
        }
        let set = |s| owner.open().unwrap().replace(Text::new(s)).unwrap();
        let lease = Lease::borrow("empty first").unwrap().unwrap();
        assert!(lease.unchanged());
        lease.restore().unwrap();
        assert_eq!(unsafe { CountClipboardFormats() }, 0);
        set("Original 🌍");
        let lease = Lease::borrow("hello\r\nनमस्ते").unwrap().unwrap();
        assert_eq!(read().as_deref(), Some("hello\r\nनमस्ते"));
        assert!(lease.unchanged());
        lease.restore().unwrap();
        assert_eq!(read().as_deref(), Some("Original 🌍"));
        let lease = Lease::borrow("temporary").unwrap().unwrap();
        set("new selection");
        assert!(!lease.unchanged());
        lease.restore().unwrap();
        assert_eq!(read().as_deref(), Some("new selection"));
        owner.open().unwrap().replace(None).unwrap();
    }

    #[test]
    fn never_borrow_rich_or_unknown_clipboards() {
        for format in [0, 2, 8, 15, 17, 0xc000, 0xffff] {
            assert!(!plain(format));
        }
        assert!([1, 7, 13, 16].into_iter().all(plain));
    }
}
