//! The camera of a phone as a webcam of this computer. Windows shows other programs the webcam that is in `smooth-camera`. When one
//! of them wants a picture, that library says so over a pipe, and only after a yes the camera of the phone is switched on.
use super::wifi::{phone, session, take, take_all};
use crate::util::{reg_delete_tree, reg_set_text, reg_text, thread};
use crate::Post;
use smooth_camera::{CLASS, FAST, NO, PIPE, SIZES};
use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Pipes::*;
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Front,
    Back,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Camera {
    /// A program wants it, and waits for `answer`.
    Wanted,
    /// It wants it no longer, or has got its answer.
    Settled,
    /// Yes, but there is no phone.
    Missing,
    /// Windows did not take the webcam.
    Failed,
}

/// Nobody has to hurry, but a program does not wait forever either.
pub const PATIENCE: Duration = Duration::from_secs(30);
/// Programs often stop a camera and start it again at once, for another size. That needs no second yes.
const AGAIN: Duration = Duration::from_secs(8);
/// How long a phone may be gone while its camera is in use.
const GONE: Duration = Duration::from_secs(20);

#[derive(Default)]
struct Now {
    /// The number of the last wish. Whoever has an older one is no longer wanted.
    turn: u32,
    /// What was said: a side, or no.
    said: Option<Option<Side>>,
}
static NOW: Mutex<Now> = Mutex::new(Now { turn: 0, said: None });
static SAID: Condvar = Condvar::new();
fn now() -> MutexGuard<'static, Now> {
    NOW.lock().unwrap_or_else(PoisonError::into_inner)
}
fn wanted(turn: u32) -> bool {
    now().turn == turn
}

/// The webcam is there from now on.
pub fn serve(post: Post<Camera>) {
    let turn = stop();
    thread("phone camera", move || {
        let shown = match show() {
            Ok(s) => s,
            Err(e) => {
                eprintln!("no webcam: {e}");
                return post(Camera::Failed);
            }
        };
        let mut last = None;
        while wanted(turn) {
            if let Err(e) = wait(PIPE).and_then(|p| talk(p, turn, &mut last, &|c| post(c), &film)) {
                // Whoever wanted it has left, mostly.
                if e.kind() != ErrorKind::BrokenPipe {
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        }
        unsafe {
            let _ = shown.Remove();
            let _ = shown.Shutdown();
        }
    });
}
/// Takes the webcam away.
pub fn stop() -> u32 {
    let turn = {
        let mut n = now();
        n.turn += 1;
        n.said = Some(None);
        SAID.notify_all();
        n.turn
    };
    // It may be waiting for somebody to come.
    let _ = std::fs::OpenOptions::new().access_mode(READ_WRITE).open(PIPE);
    turn
}
/// What somebody said when a program wanted the camera.
pub fn answer(side: Option<Side>) {
    now().said = Some(side);
    SAID.notify_all();
}

const READ_WRITE: u32 = FILE_READ_DATA.0 | FILE_WRITE_DATA.0 | FILE_READ_ATTRIBUTES.0 | SYNCHRONIZE.0;

fn show() -> windows::core::Result<IMFVirtualCamera> {
    unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
        let class = HSTRING::from(format!("{{{CLASS:?}}}"));
        // It is gone with this program, and only this user sees it.
        let c = MFCreateVirtualCamera(MFVirtualCameraType_SoftwareCameraSource, MFVirtualCameraLifetime_Session, MFVirtualCameraAccess_CurrentUser, w!("Smooth Phone Camera"), &class, None)?;
        c.Start(None)?;
        Ok(c)
    }
}

/// Until somebody comes to the pipe.
fn wait(name: &str) -> Result<File> {
    unsafe {
        // For us, and for the camera service of Windows and what watches over it.
        let mut who = PSECURITY_DESCRIPTOR::default();
        let rule = HSTRING::from(format!("D:P(A;;GA;;;OW)(A;;0x{READ_WRITE:x};;;LS)(A;;0x{READ_WRITE:x};;;SY)"));
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&rule, SDDL_REVISION_1, &mut who, None)?;
        let about = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: who.0, bInheritHandle: false.into() };
        let h = CreateNamedPipeW(
            &HSTRING::from(name),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            1 << 20,
            64,
            0,
            Some(&about),
        );
        let _ = LocalFree(Some(HLOCAL(who.0)));
        if h == INVALID_HANDLE_VALUE {
            return Err(Error::last_os_error());
        }
        let f = File::from_raw_handle(h.0);
        match ConnectNamedPipe(h, None) {
            Err(e) if e.code() != ERROR_PIPE_CONNECTED.to_hresult() => Err(e.into()),
            _ => Ok(f),
        }
    }
}
/// How many bytes wait in the pipe. An error if the other end has gone.
fn waiting(p: &File) -> Result<u32> {
    let mut n = 0;
    unsafe { PeekNamedPipe(HANDLE(p.as_raw_handle()), None, 0, None, Some(&mut n), None)? };
    Ok(n)
}

/// Whatever gives the pictures: from this side, in this size, as long as they are taken.
type Film<'a> = &'a dyn Fn(Side, (u32, u32), &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()>;

/// With a program that wants the camera, until it has enough. `last` is who it was before, and when that was over.
fn talk(mut pipe: File, turn: u32, last: &mut Option<(Side, Instant)>, tell: &dyn Fn(Camera), film: Film) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(2);
    while waiting(&pipe)? < 8 {
        if Instant::now() > until {
            return Err(ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let size = (u32::from_le_bytes(take(&mut pipe)?), u32::from_le_bytes(take(&mut pipe)?));
    if !SIZES.contains(&size) {
        return Err(ErrorKind::InvalidData.into());
    }
    let side = match last.filter(|(_, t)| t.elapsed() < AGAIN) {
        Some((side, _)) => Some(side),
        None => {
            now().said = None;
            tell(Camera::Wanted);
            let said = ask(&pipe, turn);
            tell(Camera::Settled);
            said?
        }
    };
    let Some(side) = side.filter(|_| wanted(turn)) else { return no(pipe) };
    let mut seen = Instant::now();
    let over = loop {
        let mut given = false;
        let r = film(side, size, &mut |p| {
            if !wanted(turn) {
                return Err(ErrorKind::BrokenPipe.into());
            }
            given = true;
            pipe.write_all(&[1])?;
            pipe.write_all(p)
        });
        if given {
            seen = Instant::now();
        }
        // The program has left, or it was the phone.
        if !wanted(turn) || waiting(&pipe).is_err() {
            break r;
        }
        if seen.elapsed() > GONE || r.as_ref().is_err_and(|e| e.kind() == ErrorKind::NotFound) {
            tell(Camera::Missing);
            return no(pipe);
        }
        std::thread::sleep(Duration::from_millis(300));
    };
    *last = Some((side, Instant::now()));
    over
}
/// What somebody says, or nothing for too long. An error if the program does not wait for it.
fn ask(pipe: &File, turn: u32) -> Result<Option<Side>> {
    let until = Instant::now() + PATIENCE;
    let mut n = now();
    while n.turn == turn && Instant::now() < until {
        if let Some(s) = n.said.take() {
            return Ok(s);
        }
        n = SAID.wait_timeout(n, Duration::from_millis(250)).unwrap_or_else(PoisonError::into_inner).0;
        waiting(pipe)?;
    }
    Ok(None)
}
fn no(mut pipe: File) -> Result<()> {
    pipe.write_all(&[NO])?;
    // Closed at once, it would be lost.
    unsafe { FlushFileBuffers(HANDLE(pipe.as_raw_handle()))? };
    Ok(())
}

/// The camera of the phone, picture by picture.
fn film(side: Side, (w, h): (u32, u32), give: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
    let phone = phone(Duration::from_secs(4)).map_err(|_| Error::from(ErrorKind::NotFound))?;
    let facing = if side == Side::Front { "front" } else { "back" };
    let wish = format!("audio=false control=false video_source=camera camera_facing={facing} camera_size={w}x{h} camera_fps={FAST} video_codec=h264 video_bit_rate=8000000");
    let mut s = session(&phone, &wish)?;
    watch(&mut s.line, (w, h), give)
}
/// What the server of scrcpy sends, as pictures in NV12.
fn watch(line: &mut impl Read, size: (u32, u32), give: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
    const ABOUT: u8 = 0x80;
    const SETUP: u8 = 0x40;
    const MOST: usize = 16 << 20;
    if take::<4>(line)? != *b"h264" {
        return Err(ErrorKind::Unsupported.into());
    }
    let mut d = Decoder::new(size)?;
    let mut setup = vec![];
    loop {
        let head = take::<12>(line)?;
        if head[0] & ABOUT != 0 {
            // Only the size, which is the one we asked for.
            continue;
        }
        let n = u32::from_be_bytes([head[8], head[9], head[10], head[11]]) as usize;
        if n > MOST {
            return Err(ErrorKind::InvalidData.into());
        }
        let part = take_all(line, n)?;
        if head[0] & SETUP != 0 {
            setup = part;
            continue;
        }
        setup.extend(part);
        d.feed(&std::mem::take(&mut setup), give)?;
    }
}

/// Turns H.264 into pictures, with what Windows has for it.
struct Decoder {
    t: IMFTransform,
    size: (u32, u32),
    /// The size with the edge that is cut off.
    whole: (u32, u32),
    /// It brings its own memory for the pictures.
    brings: bool,
    room: u32,
    at: i64,
    picture: Vec<u8>,
}
impl Decoder {
    fn new(size: (u32, u32)) -> windows::core::Result<Decoder> {
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
            let t: IMFTransform = CoCreateInstance(&CMSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)?;
            // Each picture as soon as it is there.
            t.GetAttributes()?.SetUINT32(&CODECAPI_AVLowLatencyMode, 1)?;
            let i = MFCreateMediaType()?;
            i.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            i.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            i.SetUINT64(&MF_MT_FRAME_SIZE, (size.0 as u64) << 32 | size.1 as u64)?;
            i.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_MixedInterlaceOrProgressive.0 as u32)?;
            t.SetInputType(0, &i, 0)?;
            let mut d = Decoder { t, size, whole: size, brings: false, room: 0, at: 0, picture: vec![] };
            d.settle()?;
            d.t.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            d.t.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(d)
        }
    }
    /// Agree on what comes out.
    fn settle(&mut self) -> windows::core::Result<()> {
        unsafe {
            for i in 0.. {
                let o = self.t.GetOutputAvailableType(0, i)?;
                if o.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                    self.t.SetOutputType(0, &o, 0)?;
                    let s = o.GetUINT64(&MF_MT_FRAME_SIZE)?;
                    self.whole = ((s >> 32) as u32, s as u32);
                    break;
                }
            }
            let about = self.t.GetOutputStreamInfo(0)?;
            self.brings = about.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32 != 0;
            self.room = about.cbSize;
            Ok(())
        }
    }
    fn feed(&mut self, part: &[u8], give: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
        unsafe {
            let b = MFCreateMemoryBuffer(part.len() as u32)?;
            let mut to = std::ptr::null_mut();
            b.Lock(&mut to, None, None)?;
            std::ptr::copy_nonoverlapping(part.as_ptr(), to, part.len());
            b.Unlock()?;
            b.SetCurrentLength(part.len() as u32)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&b)?;
            s.SetSampleTime(self.at)?;
            self.at += 10_000_000 / FAST as i64;
            self.t.ProcessInput(0, &s, 0)?;
        }
        while let Some(s) = self.next()? {
            self.cut(&s)?;
            give(&self.picture)?;
        }
        Ok(())
    }
    /// The next picture that is ready.
    fn next(&mut self) -> windows::core::Result<Option<IMFSample>> {
        loop {
            unsafe {
                let mut out = [MFT_OUTPUT_DATA_BUFFER::default()];
                if !self.brings {
                    let s = MFCreateSample()?;
                    s.AddBuffer(&MFCreateMemoryBuffer(self.room)?)?;
                    out[0].pSample = std::mem::ManuallyDrop::new(Some(s));
                }
                let mut status = 0;
                let r = self.t.ProcessOutput(0, &mut out, &mut status);
                let [o] = out;
                let s = std::mem::ManuallyDrop::into_inner(o.pSample);
                drop(std::mem::ManuallyDrop::into_inner(o.pEvents));
                match r {
                    Ok(()) => return Ok(s),
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.settle()?,
                    Err(e) => return Err(e),
                }
            }
        }
    }
    /// Take what is to be seen out of a picture, which may have some rows more.
    fn cut(&mut self, s: &IMFSample) -> Result<()> {
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        let (row, rows) = (self.whole.0 as usize, self.whole.1 as usize);
        unsafe {
            let b = s.ConvertToContiguousBuffer()?;
            let (mut at, mut n) = (std::ptr::null_mut(), 0);
            b.Lock(&mut at, None, Some(&mut n))?;
            let all = std::slice::from_raw_parts(at, n as usize);
            let fits = row >= w && rows >= h && all.len() >= row * rows * 3 / 2;
            if fits {
                self.picture.clear();
                let (light, color) = all.split_at(row * rows);
                for r in light.chunks_exact(row).take(h).chain(color.chunks_exact(row).take(h / 2)) {
                    self.picture.extend_from_slice(&r[..w]);
                }
            }
            b.Unlock()?;
            if fits {
                Ok(())
            } else {
                Err(ErrorKind::InvalidData.into())
            }
        }
    }
}

// The library has to be where the camera service may read it and only an administrator may write, and under HKEY_LOCAL_MACHINE.

/// The library, next to the program or in its place.
pub const LIBRARY: &str = "smooth_camera.dll";
fn key() -> String {
    format!(r"SOFTWARE\Classes\CLSID\{{{CLASS:?}}}")
}
fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramW6432").or_else(|| std::env::var_os("ProgramFiles")).unwrap_or_default()).join("Smooth")
}
/// Whether the camera service finds it.
pub fn installed() -> bool {
    reg_text(HKEY_LOCAL_MACHINE, &format!(r"{}\InprocServer32", key()), "").is_some_and(|p| Path::new(&p).is_file())
}
/// Put it there, for which one has to be an administrator.
pub fn install(from: &Path) -> Result<()> {
    std::fs::create_dir_all(home())?;
    let to = home().join(LIBRARY);
    // One that is in use can be moved, but not written over.
    let old = to.with_extension("old");
    let _ = std::fs::remove_file(&old);
    if to.exists() {
        std::fs::rename(&to, &old)?;
    }
    std::fs::copy(from, &to)?;
    let _ = std::fs::remove_file(&old);
    let k = key();
    reg_set_text(HKEY_LOCAL_MACHINE, &k, "", "Smooth Phone Camera")?;
    reg_set_text(HKEY_LOCAL_MACHINE, &format!(r"{k}\InprocServer32"), "", &to.to_string_lossy())?;
    reg_set_text(HKEY_LOCAL_MACHINE, &format!(r"{k}\InprocServer32"), "ThreadingModel", "Both")?;
    Ok(())
}
pub fn uninstall() {
    reg_delete_tree(HKEY_LOCAL_MACHINE, &key());
    for f in [LIBRARY.into(), Path::new(LIBRARY).with_extension("old")] {
        let _ = std::fs::remove_file(home().join(f));
    }
    // Only if nothing else is in it.
    let _ = std::fs::remove_dir(home());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    #[test]
    fn what_a_phone_sends_becomes_pictures() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        // Five pictures in red, 1920 × 1080, which are 1088 rows high inside.
        let film = include_bytes!("red.h264");
        let mut s = b"h264".to_vec();
        s.extend([0x80, 0, 0, 0, 0, 0, 7, 128, 0, 0, 4, 56]);
        s.extend([0u8; 8]);
        s.extend((film.len() as u32).to_be_bytes());
        s.extend(film);
        let mut n = 0;
        let end = watch(&mut &s[..], (1920, 1080), &mut |p| {
            assert_eq!(p.len(), 1920 * 1080 * 3 / 2);
            let (y, c) = (p[1920 * 540 + 960], &p[1920 * 1080 + 1920 * 270 + 960..][..2]);
            assert!(y.abs_diff(81) < 4 && c[0].abs_diff(90) < 4 && c[1].abs_diff(240) < 4, "{y} {c:?}");
            n += 1;
            Ok(())
        });
        assert_eq!(end.unwrap_err().kind(), ErrorKind::UnexpectedEof);
        assert!(n >= 1, "{n}");
    }
    /// All in one, as they share what was said.
    #[test]
    fn nobody_sees_anything_without_a_yes() {
        let name = format!(r"\\.\pipe\smooth-camera-test-{}", std::process::id());
        let filmed = AtomicU32::new(0);
        let film = |side, size: (u32, u32), give: &mut dyn FnMut(&[u8]) -> Result<()>| {
            assert_eq!(side, Side::Back);
            filmed.fetch_add(1, Relaxed);
            loop {
                give(&vec![9; (size.0 * size.1 * 3 / 2) as usize])?;
            }
        };
        let client = |wait_for: bool| {
            let n = name.clone();
            std::thread::spawn(move || {
                let mut c = loop {
                    match std::fs::OpenOptions::new().access_mode(READ_WRITE).open(&n) {
                        Ok(c) => break c,
                        Err(_) => std::thread::sleep(Duration::from_millis(5)),
                    }
                };
                c.write_all(&[1280u32.to_le_bytes(), 720u32.to_le_bytes()].concat()).unwrap();
                let mut b = [7];
                if wait_for {
                    c.read_exact(&mut b).unwrap();
                }
                if b[0] == 1 {
                    c.read_exact(&mut vec![0; 1280 * 720 * 3 / 2]).unwrap();
                }
                b[0]
            })
        };
        let (turn, mut last) = (now().turn, None);
        // No.
        let c = client(true);
        let say = |with: Option<Side>| {
            move |c| {
                if c == Camera::Wanted {
                    answer(with)
                }
            }
        };
        talk(wait(&name).unwrap(), turn, &mut last, &say(None), &film).unwrap();
        assert_eq!((c.join().unwrap(), filmed.load(Relaxed)), (NO, 0));
        // It does not wait for an answer.
        let c = client(false);
        let settled = AtomicU32::new(0);
        let r = talk(wait(&name).unwrap(), turn, &mut last, &|c| _ = settled.fetch_add((c == Camera::Settled) as u32, Relaxed), &film);
        assert!(r.is_err() && settled.load(Relaxed) == 1 && filmed.load(Relaxed) == 0);
        c.join().unwrap();
        // Yes, and right after that without a question.
        let c = client(true);
        assert!(talk(wait(&name).unwrap(), turn, &mut last, &say(Some(Side::Back)), &film).is_err());
        assert_eq!((c.join().unwrap(), filmed.load(Relaxed)), (1, 1));
        let c = client(true);
        assert!(talk(wait(&name).unwrap(), turn, &mut last, &|_| panic!("asked again"), &film).is_err());
        assert_eq!((c.join().unwrap(), filmed.load(Relaxed)), (1, 2));
    }
}
