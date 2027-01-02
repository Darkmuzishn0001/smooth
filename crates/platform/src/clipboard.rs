//! Reading and writing the clipboard. Anything a password manager marks as secret is ignored.
use crate::image::Pixels;
use std::cell::RefCell;
use std::sync::{Mutex, OnceLock, PoisonError};
#[path = "clipboard_read.rs"]
mod clipboard_read;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Debug, PartialEq)]
pub enum Clip {
    Text(String),
    Files(Vec<String>),
    Image(Pixels),
    /// A picture as a PNG file has it, with whatever is transparent in it.
    Png(Vec<u8>),
}

struct Open;
impl Open {
    fn new(owner: isize) -> Option<Open> {
        Open::within(owner, 8)
    }
    fn within(owner: isize, tries: u32) -> Option<Open> {
        // Another program may be holding it for a moment.
        for _ in 0..tries {
            if unsafe { OpenClipboard(Some(crate::util::hwnd(owner))) }.is_ok() {
                return Some(Open);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        None
    }
}
impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

/// The window that last put something in.
pub fn owner() -> isize {
    unsafe { GetClipboardOwner() }.map_or(0, crate::util::id)
}
/// The program that window belongs to, if it can be told.
pub fn owner_program() -> Option<String> {
    let h = unsafe { GetClipboardOwner() }.ok()?;
    crate::util::process_path(crate::wins::pid(h))
}
/// Wait until nothing has changed for a moment, without opening the clipboard: whoever still works on it would find us in
/// the way. Two seconds at most.
pub fn settle() {
    settled(|| unsafe { GetClipboardSequenceNumber() }, || std::thread::sleep(std::time::Duration::from_millis(50)));
}
fn settled(sequence: impl Fn() -> u32, mut rest: impl FnMut()) {
    let (mut last, mut still) = (sequence(), 0);
    for _ in 0..40 {
        rest();
        let now = sequence();
        still = if now == last { still + 1 } else { 0 };
        last = now;
        if still == 6 {
            return;
        }
    }
}
/// Ask to be told, through `WM_CLIPBOARDUPDATE`, when the clipboard changes.
pub fn watch(h: isize) {
    unsafe {
        let _ = AddClipboardFormatListener(crate::util::hwnd(h));
    }
}

/// More than this is not something to keep a note of.
const LONGEST: usize = 200_000;
/// Nor are more files than this. A part of them would look like all, and long lists take Windows ever longer.
const MOST_FILES: u32 = 2_000;
/// The name under which programs leave a picture as a PNG file.
const PNG: PCWSTR = w!("PNG");

/// Text in a block of memory that another program filled, with or without a zero at its end.
/// # Safety
/// `g` must be a live handle.
pub unsafe fn text_in(g: HGLOBAL) -> Option<String> {
    text_bytes(&unsafe { copy(g) }?)
}
fn text_bytes(b: &[u8]) -> Option<String> {
    let t = crate::util::text(&b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect::<Vec<_>>());
    (!t.trim().is_empty() && t.len() < LONGEST).then_some(t)
}
fn bytes(format: u32) -> Option<Vec<u8>> {
    unsafe { copy(HGLOBAL(GetClipboardData(format).ok()?.0)) }
}
unsafe fn copy(g: HGLOBAL) -> Option<Vec<u8>> {
    unsafe {
        let p = GlobalLock(g) as *const u8;
        if p.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(p, GlobalSize(g)).to_vec();
        let _ = GlobalUnlock(g);
        Some(v)
    }
}

/// Only the text, for a field of ours. Whoever pastes means it, so secrets are read too, and a picture is not even looked at.
pub fn read_text(owner: isize) -> Option<String> {
    let _open = Open::new(owner)?;
    unsafe { text_in(HGLOBAL(GetClipboardData(CF_UNICODETEXT.0 as u32).ok()?.0)) }
}

/// A window for a thread to read with. Windows lets everyone in who names the same window, or none at
/// all, and whoever closes the clipboard first closes it for the others too.
pub fn reader() -> isize {
    unsafe { CreateWindowExW(Default::default(), w!("STATIC"), None, Default::default(), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None) }.map_or(0, crate::util::id)
}

/// For keeping, so secrets are left out.
/// Several notifications may refer to the same clipboard contents. Check while
/// open, before copying or decoding a potentially large bitmap. Zero is unknown.
/// Nobody tells twice, so this waits up to two seconds for its turn: not for the thread with the windows.
pub fn read_changed(owner: isize, last: &mut u32) -> Option<Clip> {
    clipboard_read::changed(
        last,
        || unsafe { GetClipboardSequenceNumber() },
        || Open::within(owner, 400),
        || {
            if secret() {
                None
            } else {
                read_open()
            }
        },
        Reading::finish,
    )
}

fn has(format: u32) -> bool {
    unsafe { IsClipboardFormatAvailable(format) }.is_ok()
}
fn secret() -> bool {
    let named = |name| Some(unsafe { RegisterClipboardFormatW(name) }).filter(|f| has(*f));
    named(w!("ExcludeClipboardContentFromMonitorProcessing")).is_some()
        || named(w!("Clipboard Viewer Ignore")).is_some()
        || named(w!("CanIncludeInClipboardHistory")).and_then(bytes).is_some_and(|b| b.first() == Some(&0))
        // A page cannot mark anything as secret, but Chrome, Edge and the like leave its address.
        || named(w!("Chromium internal source URL")).and_then(bytes).is_some_and(|b| from_passwords(&b))
}
/// Whether an address is a page of Google Password Manager.
fn from_passwords(url: &[u8]) -> bool {
    url.starts_with(b"https://passwords.google.com/")
}

/// The clipboard bytes we own. Decoding text or a DIB needs no clipboard access.
enum Reading {
    Ready(Clip),
    Text(Vec<u8>),
    Dib(Vec<u8>),
}
impl Reading {
    fn finish(self) -> Option<Clip> {
        match self {
            Self::Ready(clip) => Some(clip),
            Self::Text(bytes) => text_bytes(&bytes).map(Clip::Text),
            Self::Dib(bytes) => dib(&bytes).map(Clip::Image),
        }
    }
}
fn read_open() -> Option<Reading> {
    unsafe {
        if has(CF_HDROP.0 as u32) {
            let d = HDROP(GetClipboardData(CF_HDROP.0 as u32).ok()?.0);
            return Some(Clip::Files(dropped(d))).filter(|c| *c != Clip::Files(vec![])).map(Reading::Ready);
        }
        if has(CF_UNICODETEXT.0 as u32) {
            return bytes(CF_UNICODETEXT.0 as u32).map(Reading::Text);
        }
        // The usual bitmap knows nothing of transparency.
        let png = RegisterClipboardFormatW(PNG);
        if let Some(b) = has(png).then(|| bytes(png)).flatten().filter(|b| b.starts_with(b"\x89PNG\r\n\x1a\n")) {
            return Some(Reading::Ready(Clip::Png(b)));
        }
        if has(CF_DIB.0 as u32) {
            return bytes(CF_DIB.0 as u32).map(Reading::Dib);
        }
        None
    }
}

/// Paths carried by a drag or a file copy; none if there are too many.
pub fn dropped(d: HDROP) -> Vec<String> {
    unsafe {
        let n = DragQueryFileW(d, u32::MAX, None);
        if n > MOST_FILES {
            return vec![];
        }
        (0..n)
            .map(|i| {
                let mut b = vec![0u16; DragQueryFileW(d, i, None) as usize + 1];
                DragQueryFileW(d, i, Some(&mut b));
                crate::util::text(&b)
            })
            .collect()
    }
}

/// A device-independent bitmap. GDI converts every variant for us.
fn dib(b: &[u8]) -> Option<Pixels> {
    unsafe {
        if b.len() < size_of::<BITMAPINFOHEADER>() {
            return None;
        }
        let h = std::ptr::read_unaligned(b.as_ptr() as *const BITMAPINFOHEADER);
        let (w, rows) = (h.biWidth, h.biHeight.unsigned_abs());
        if h.biSize < 40 || w <= 0 || rows == 0 || w > 20_000 || rows > 20_000 || w as usize * rows as usize > crate::image::MOST_PIXELS || !matches!(h.biBitCount, 8 | 16 | 24 | 32) {
            return None;
        }
        let colors = if h.biBitCount <= 8 {
            if h.biClrUsed > 0 {
                h.biClrUsed.min(256)
            } else {
                1 << h.biBitCount
            }
        } else {
            h.biClrUsed.min(256)
        };
        let masks = if h.biCompression == BI_BITFIELDS.0 && h.biSize == 40 { 12 } else { 0 };
        let start = h.biSize as usize + masks + colors as usize * 4;
        let stride = (w as usize * h.biBitCount as usize).div_ceil(32) * 4;
        if b.len() < start + stride * rows as usize {
            return None;
        }
        let dc = GetDC(None);
        let bmp = CreateDIBitmap(dc, Some(&h), CBM_INIT as u32, Some(b.as_ptr().add(start) as _), Some(b.as_ptr() as *const BITMAPINFO), DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        let p = crate::image::from_hbitmap(bmp);
        let _ = DeleteObject(bmp.into());
        let mut p = p?;
        p.bgra.as_chunks_mut::<4>().0.iter_mut().for_each(|q| q[3] = 255);
        Some(p)
    }
}

/// The picture on white paper, from the bottom row up.
fn as_dib(p: &Pixels) -> Vec<u8> {
    let h = BITMAPINFOHEADER { biSize: 40, biWidth: p.w as i32, biHeight: p.h as i32, biPlanes: 1, biBitCount: 32, ..Default::default() };
    let mut b = Vec::with_capacity(40 + p.bgra.len());
    b.extend_from_slice(unsafe { std::slice::from_raw_parts(&h as *const _ as *const u8, 40) });
    for row in p.bgra.chunks_exact(p.w as usize * 4).rev() {
        b.extend(row.as_chunks::<4>().0.iter().flat_map(|q| {
            let rest = 255 - q[3];
            [q[0].saturating_add(rest), q[1].saturating_add(rest), q[2].saturating_add(rest), 255]
        }));
    }
    b
}
fn put(format: u32, data: &[u8]) -> bool {
    unsafe {
        let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, data.len()) else { return false };
        let p = GlobalLock(g) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(g));
            return false;
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        let _ = GlobalUnlock(g);
        if SetClipboardData(format, Some(HANDLE(g.0))).is_ok() {
            true
        } else {
            let _ = GlobalFree(Some(g));
            false
        }
    }
}
/// DROPFILES: offset 20, unicode names, a double zero at the end.
fn named(files: &[String]) -> Vec<u8> {
    let mut b = vec![0u8; 20];
    b[0] = 20;
    b[16] = 1;
    b.extend(files.iter().flat_map(|f| f.encode_utf16().chain([0])).chain([0]).flat_map(u16::to_le_bytes));
    b
}
/// For so long whoever pastes waits for what was promised. Windows has it so.
pub const PATIENCE: std::time::Duration = std::time::Duration::from_secs(30);
/// Brings files, and says whether they are there.
pub type Bring = fn(&[String]) -> bool;
/// Files that are brought only once somebody pastes them.
struct Promise {
    files: Vec<String>,
    bring: Bring,
}
impl Promise {
    /// Windows asks for it on the thread with the window, and whoever pastes waits for that.
    fn keep(&self, format: u32) {
        if !(self.bring)(&self.files) {
            return;
        }
        if format == CF_HDROP.0 as u32 {
            put(format, &named(&self.files));
        } else if let Ok(p) = crate::image::load(&self.files[0], PHOTO) {
            put(format, &as_dib(&p));
        }
    }
}
/// The longer side of a photo where it is pasted as a picture. Pasted as a file it is as it was taken.
const PHOTO: u32 = 4096;
/// It goes onto the clipboard next.
static NEXT: Mutex<Option<Promise>> = Mutex::new(None);

/// Put files on the clipboard that are not here yet. A single picture can be pasted as one, too. Programs that keep what is
/// copied are asked to leave it out: they would fetch it at once.
pub fn promise(files: Vec<String>, bring: Bring) {
    // They are brought on a thread of its own, or ours would stand still for as long as that takes.
    static WINDOW: OnceLock<isize> = OnceLock::new();
    let h = *WINDOW.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        crate::util::thread("promises", move || unsafe {
            let instance = GetModuleHandleW(None).map(HINSTANCE::from).unwrap_or_default();
            let class = w!("Smooth.Promises");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(promises), hInstance: instance, lpszClassName: class, ..Default::default() });
            let h = CreateWindowExW(Default::default(), class, None, Default::default(), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(instance), None);
            let _ = tx.send(h.map_or(0, crate::util::id));
            let mut m = MSG::default();
            while GetMessageW(&mut m, None, 0, 0).as_bool() {
                DispatchMessageW(&m);
            }
        });
        rx.recv().unwrap_or(0)
    });
    *NEXT.lock().unwrap_or_else(PoisonError::into_inner) = Some(Promise { files, bring });
    unsafe {
        let _ = PostMessageW(Some(crate::util::hwnd(h)), WM_APP, WPARAM(0), LPARAM(0));
    }
}
/// Whether the one who asks for a promise does so because the user pastes: it is the program in front, or belongs to it, and
/// somebody has just used the keyboard or the mouse. Download managers and the like look at whatever is copied, also at what
/// they are asked to leave out.
pub fn pasted() -> bool {
    use crate::wins::pid;
    if crate::util::idle_seconds() > 2 {
        return false;
    }
    unsafe {
        let front = GetForegroundWindow();
        // It need not say who it is.
        let Ok(asks) = GetOpenClipboardWindow() else { return true };
        let (asks, program) = (pid(asks), pid(front));
        // Apps from the store are in a window of Windows.
        let inner = || FindWindowExW(Some(front), None, w!("Windows.UI.Core.CoreWindow"), None).is_ok_and(|h| pid(h) == asks);
        program != 0 && (asks == program || inner() || crate::util::ancestry(asks).contains(&program))
    }
}
extern "system" fn promises(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    thread_local!(static NOW: RefCell<Option<Promise>> = const { RefCell::new(None) });
    match msg {
        WM_APP => unsafe {
            let Some(p) = NEXT.lock().unwrap_or_else(PoisonError::into_inner).take() else { return LRESULT(0) };
            let Some(_open) = Open::within(crate::util::id(h), 400) else { return LRESULT(0) };
            let _ = EmptyClipboard();
            if !leave_out() {
                return LRESULT(0);
            }
            let _ = SetClipboardData(CF_HDROP.0 as u32, None);
            if p.files.len() == 1 && smooth_core::stash::is_picture(&p.files[0]) {
                let _ = SetClipboardData(CF_DIB.0 as u32, None);
            }
            NOW.set(Some(p));
        },
        WM_RENDERFORMAT => NOW.with_borrow(|p| {
            if let Some(p) = p {
                p.keep(w.0 as u32);
            }
        }),
        // Something else was copied.
        WM_DESTROYCLIPBOARD => NOW.set(None),
        _ => return unsafe { DefWindowProcW(h, msg, w, l) },
    }
    LRESULT(0)
}
/// Ask all who keep what is copied not to do that now.
fn leave_out() -> bool {
    let names = [w!("ExcludeClipboardContentFromMonitorProcessing"), w!("CanIncludeInClipboardHistory"), w!("CanUploadToCloudClipboard")];
    names.iter().all(|n| put(unsafe { RegisterClipboardFormatW(*n) }, &0u32.to_le_bytes()))
}
pub fn write(owner: isize, c: &Clip) -> bool {
    write_as(owner, c, false)
}
/// The same for a login code or a password: it can be pasted, but Windows is asked not to keep it in its clipboard history
/// or send it to other devices, and other programs that keep what is copied are asked to leave it out.
pub fn write_secret(owner: isize, t: &str) -> bool {
    write_as(owner, &Clip::Text(t.into()), true)
}
fn write_as(owner: isize, c: &Clip, secret: bool) -> bool {
    unsafe {
        let Some(_open) = Open::new(owner) else { return false };
        let _ = EmptyClipboard();
        // Better not copied than kept where nobody expects it.
        if secret && !leave_out() {
            return false;
        }
        match c {
            Clip::Text(t) => put(CF_UNICODETEXT.0 as u32, &t.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<_>>()),
            Clip::Files(f) => put(CF_HDROP.0 as u32, &named(f)),
            Clip::Image(p) => put(CF_DIB.0 as u32, &as_dib(p)),
            // Both, because half of all programs know only one of them.
            Clip::Png(b) => {
                let plain = crate::image::decode(b, 0).is_ok_and(|p| put(CF_DIB.0 as u32, &as_dib(&p)));
                put(RegisterClipboardFormatW(PNG), b) || plain
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn it_waits_until_the_clipboard_is_left_alone() {
        let rests = |changes: &dyn Fn(u32) -> u32| {
            let n = std::cell::Cell::new(0);
            settled(|| changes(n.get()), || n.set(n.get() + 1));
            n.get()
        };
        assert_eq!(rests(&|_| 7), 6, "nobody is at it");
        assert_eq!(rests(&|n| n.min(4)), 10, "from the last change on");
        assert_eq!(rests(&|n| n), 40, "not forever");
    }
    #[test]
    fn pages_with_passwords_are_told_apart() {
        assert!(from_passwords(b"https://passwords.google.com/entry/1?x=2\0"));
        for other in ["https://www.google.com/search?q=passwords.google.com", "https://passwords.google.com.example.com/", "https://example.com/https://passwords.google.com/", ""] {
            assert!(!from_passwords(other.as_bytes()), "{other}");
        }
    }
    #[test]
    fn captured_text_keeps_its_existing_rules() {
        let bytes = |s: &str| s.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>();
        assert_eq!(Reading::Text(bytes("Việt Nam\0discarded")).finish(), Some(Clip::Text("Việt Nam".into())));
        assert_eq!(Reading::Text(bytes("   \0")).finish(), None);
        assert_eq!(Reading::Text(bytes(&"a".repeat(LONGEST))).finish(), None);
    }

    #[test]
    fn transparent_pictures_lie_on_white() {
        // Clear, half red (premultiplied), solid blue, above a row of black.
        let top = [[0, 0, 0, 0], [0, 0, 128, 128], [255, 0, 0, 255]];
        let p = Pixels { w: 3, h: 2, bgra: top.into_iter().chain([[0, 0, 0, 255]; 3]).flatten().collect() };
        let back = dib(&as_dib(&p)).unwrap();
        let want = [[255, 255, 255, 255], [127, 127, 255, 255], [255, 0, 0, 255]];
        assert_eq!((back.w, back.h), (3, 2));
        assert_eq!(back.bgra, want.into_iter().chain([[0, 0, 0, 255]; 3]).flatten().collect::<Vec<u8>>());
    }
    #[test]
    fn many_files_are_kept_whole_or_not_at_all() {
        let kept = |n: u32| {
            let paths: Vec<String> = (0..n).map(|i| format!(r"C:\Trip\{i}.jpg")).collect();
            // DROPFILES, as in `write`.
            let mut b = vec![0u8; 20];
            b[0] = 20;
            b[16] = 1;
            b.extend(paths.iter().flat_map(|p| p.encode_utf16().chain([0])).chain([0]).flat_map(u16::to_le_bytes));
            unsafe {
                let g = GlobalAlloc(GMEM_FIXED, b.len()).unwrap();
                std::ptr::copy_nonoverlapping(b.as_ptr(), g.0 as *mut u8, b.len());
                let v = dropped(HDROP(g.0));
                let _ = GlobalFree(Some(g));
                (v == paths, v.len())
            }
        };
        assert_eq!(kept(800), (true, 800));
        assert_eq!(kept(MOST_FILES), (true, 2000));
        assert_eq!(kept(MOST_FILES + 1), (false, 0));
    }
    /// On a clipboard of its own, as the one of the user is left alone: the whole process moves there.
    #[test]
    #[ignore = "moves the process to another window station; run it by its name"]
    fn files_are_brought_once_when_they_are_pasted() {
        use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
        use windows::Win32::System::StationsAndDesktops::*;
        static ASKED: AtomicU32 = AtomicU32::new(0);
        fn bring(f: &[String]) -> bool {
            ASKED.fetch_add(1, Relaxed);
            if std::path::Path::new(&f[0]).exists() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_secs(std::env::var("SMOOTH_SLOW").ok().and_then(|s| s.parse().ok()).unwrap_or(1)));
            std::fs::write(&f[0], "here").is_ok()
        }
        unsafe {
            let own = CreateWindowStationW(None, 0, 0x37f, None).unwrap();
            SetProcessWindowStation(own).unwrap();
            let desk = CreateDesktopW(w!("trial"), None, None, Default::default(), 0x1ff, None).unwrap();
            SetThreadDesktop(desk).unwrap();
        }
        let file = std::env::temp_dir().join("smooth promise.png").to_string_lossy().into_owned();
        let reader = reader();
        assert_ne!(reader, 0);
        promise(vec![file.clone()], bring);
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(has(CF_HDROP.0 as u32) && has(CF_DIB.0 as u32));
        assert!(read_changed(reader, &mut 0).is_none() && ASKED.load(Relaxed) == 0, "whoever keeps what is copied does not fetch it");
        let began = std::time::Instant::now();
        let paste = || {
            let _open = Open::new(reader).unwrap();
            let all = unsafe { GetClipboardData(CF_HDROP.0 as u32) }.map(|d| dropped(HDROP(d.0)));
            println!("{all:?} after {:?}", began.elapsed());
            all.ok()
        };
        // Whoever has given up gets it the next time.
        while paste().is_none() {
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
        assert_eq!(paste().unwrap(), std::slice::from_ref(&file));
        assert!(ASKED.load(Relaxed) == 1 || began.elapsed() > PATIENCE);
        assert!(write(reader, &Clip::Text("else".into())) && !has(CF_HDROP.0 as u32));
        std::fs::remove_file(file).unwrap();
    }
}
