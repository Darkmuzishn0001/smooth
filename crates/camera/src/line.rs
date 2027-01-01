//! The pipe to Smooth. Whoever wants the picture says how large, as two numbers of 32 bits, and gets one picture after the
//! other in NV12. Before each goes a byte: `PICTURE`, or `NO` if somebody does not want the camera to be used.
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::IO::CancelSynchronousIo;

pub const PIPE: &str = r"\\.\pipe\smooth-camera";
/// The sizes that are offered, the preferred one first.
pub const SIZES: [(u32, u32); 2] = [(1280, 720), (1920, 1080)];
/// Pictures in a second.
pub const FAST: u32 = 30;
const PICTURE: u8 = 1;
/// The answer if somebody does not want the camera to be used.
pub const NO: u8 = 0;
/// To read and to write, and nothing else: Smooth lets nobody do more.
const RIGHTS: u32 = 0x0010_0083;
/// `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`: whoever is at the other end must not act in our name.
const WARY: u32 = 0x0010_0000 | 0x0001_0000;

/// A dark picture.
fn dark(w: u32, h: u32) -> Vec<u8> {
    let n = (w * h) as usize;
    let mut p = vec![24; n];
    p.resize(n + n / 2, 128);
    p
}

pub struct Line {
    last: Arc<Mutex<Vec<u8>>>,
    over: Arc<AtomicBool>,
    listener: Option<JoinHandle<()>>,
}
impl Line {
    pub fn new(w: u32, h: u32) -> Line {
        let (last, over) = (Arc::new(Mutex::new(dark(w, h))), Arc::new(AtomicBool::new(false)));
        let (l, o) = (last.clone(), over.clone());
        let listener = std::thread::Builder::new().name("smooth camera line".into()).spawn(move || {
            while !o.load(Relaxed) {
                match listen(w, h, &l, &o) {
                    Ok(()) => break,
                    Err(_) => *l.lock().unwrap_or_else(PoisonError::into_inner) = dark(w, h),
                }
                // Smooth is not there, or it was started again.
                for _ in 0..10 {
                    if !o.load(Relaxed) {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        });
        Line { last, over, listener: listener.ok() }
    }
    /// The last picture there is.
    pub fn copy(&self, to: &mut [u8]) {
        let p = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let n = p.len().min(to.len());
        to[..n].copy_from_slice(&p[..n]);
    }
}
impl Drop for Line {
    fn drop(&mut self) {
        self.over.store(true, Relaxed);
        // It may be waiting for a picture that only comes when somebody says yes. Smooth sees the pipe close, and asks no longer.
        let Some(l) = self.listener.take() else { return };
        for _ in 0..100 {
            if l.is_finished() {
                break;
            }
            unsafe {
                let _ = CancelSynchronousIo(HANDLE(l.as_raw_handle()));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Until it is over, or somebody said no.
fn listen(w: u32, h: u32, last: &Mutex<Vec<u8>>, over: &AtomicBool) -> std::io::Result<()> {
    let mut pipe: File = OpenOptions::new().access_mode(RIGHTS).custom_flags(WARY).open(if cfg!(test) { r"\\.\pipe\nobody" } else { PIPE })?;
    pipe.write_all(&[w.to_le_bytes(), h.to_le_bytes()].concat())?;
    let mut next = dark(w, h);
    while !over.load(Relaxed) {
        let mut what = [0];
        pipe.read_exact(&mut what)?;
        if what[0] != PICTURE {
            return Ok(());
        }
        pipe.read_exact(&mut next)?;
        std::mem::swap(&mut next, &mut *last.lock().unwrap_or_else(PoisonError::into_inner));
    }
    Ok(())
}
