//! An Android phone over Wi-Fi: its sound, and one clipboard for both. Android lets only its debugging tools read the
//! clipboard at any time, so this goes through `adb`, which finds a paired phone by itself, and the part of scrcpy that
//! runs on the phone (<https://github.com/Genymobile/scrcpy>, Apache License 2.0). Both are used only if they lie in the
//! folder `phone` next to the settings. What is sent between `adb` and the phone is encrypted.
use crate::util::{data_dir, thread};
use crate::Post;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddrV4, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

/// The server answers only to its own version.
const VERSION: &str = "5.2";
/// The server of scrcpy on the phone.
pub(super) const ON_PHONE: &str = "/data/local/tmp/smooth-phone.jar";

pub(super) fn tool(name: &str) -> PathBuf {
    data_dir().join("phone").join(name)
}
/// Whether the tools are there. It says nothing about a phone.
pub fn ready() -> bool {
    tool("adb.exe").exists() && tool("scrcpy-server").exists()
}
fn adb(args: &[&str]) -> Result<()> {
    let done = Command::new(tool("adb.exe")).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW.0).status()?;
    done.success().then_some(()).ok_or_else(|| Error::other("adb"))
}

/// Ask `adb`, which runs in the background and listens on this computer only. The last of `services` goes on in what is returned.
pub(super) fn ask(services: &[&str]) -> Result<TcpStream> {
    let mut s = TcpStream::connect_timeout(&SocketAddrV4::new(Ipv4Addr::LOCALHOST, 5037).into(), Duration::from_secs(2))?;
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(Duration::from_secs(8)))?;
    for service in services {
        s.write_all(format!("{:04x}{service}", service.len()).as_bytes())?;
        if take::<4>(&mut s)? != *b"OKAY" {
            return Err(ErrorKind::NotFound.into());
        }
    }
    Ok(s)
}
pub(super) fn take<const N: usize>(s: &mut impl Read) -> Result<[u8; N]> {
    let mut b = [0; N];
    s.read_exact(&mut b)?;
    Ok(b)
}
pub(super) fn take_all(s: &mut impl Read, n: usize) -> Result<Vec<u8>> {
    let mut b = vec![0; n];
    s.read_exact(&mut b)?;
    Ok(b)
}
/// A text with its length before it, in four hexadecimal digits.
pub(super) fn answer(s: &mut impl Read) -> Result<String> {
    let n = take::<4>(s)?;
    let n = std::str::from_utf8(&n).ok().and_then(|n| usize::from_str_radix(n, 16).ok()).ok_or(ErrorKind::InvalidData)?;
    Ok(String::from_utf8_lossy(&take_all(s, n)?).into_owned())
}
/// The first phone in a list of devices that lets us in. Emulators are no phones.
fn first(devices: &str) -> Option<String> {
    let one = |l: &str| l.split_once('\t').filter(|(name, state)| *state == "device" && !name.starts_with("emulator-")).map(|(name, _)| name.to_string());
    devices.lines().find_map(one)
}
/// The stream that tells which devices there are, now and whenever that changes.
fn devices() -> Result<TcpStream> {
    ask(&["host:track-devices"]).or_else(|_| {
        adb(&["start-server"])?;
        ask(&["host:track-devices"])
    })
}
/// The phone that is there, or comes within `patience`.
pub(super) fn phone(patience: Duration) -> Result<String> {
    let (mut s, until) = (devices()?, Instant::now() + patience);
    loop {
        if let Some(p) = first(&answer(&mut s)?) {
            return Ok(p);
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        s.set_read_timeout(Some(left))?;
    }
}

/// The service that hands the next one to this phone.
pub(super) fn to(phone: &str) -> String {
    format!("host:transport:{phone}")
}

/// What runs on the phone, which ends with this.
pub(super) struct Session {
    pub line: TcpStream,
    _shell: TcpStream,
}
pub(super) fn session(phone: &str, wish: &str) -> Result<Session> {
    super::files::place(phone, &mut std::fs::File::open(tool("scrcpy-server"))?, ON_PHONE)?;
    // So that two at the same time do not meet.
    let name = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros() as u32 & 0x7fff_ffff);
    let to = to(phone);
    let run = format!(
        "shell:CLASSPATH={ON_PHONE} app_process / com.genymobile.scrcpy.Server {VERSION} scid={name:08x} log_level=error tunnel_forward=true cleanup=false power_on=false send_device_meta=false {wish}"
    );
    let _shell = ask(&[&to, &run])?;
    let (door, until) = (format!("localabstract:scrcpy_{name:08x}"), Instant::now() + Duration::from_secs(6));
    loop {
        match ask(&[&to, &door]) {
            Ok(mut line) => {
                // One byte to say hello.
                take::<1>(&mut line)?;
                return Ok(Session { line, _shell });
            }
            Err(e) if Instant::now() > until => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// 48 kHz, two channels of 16 bits: what the phone sends.
const RATE: u32 = 48_000;
const FRAME: usize = 4;
/// This much is kept ready, in frames. Over a good Wi-Fi some sound still comes 90 ms late.
const AHEAD: u32 = RATE * 12 / 100;
/// With more than this the sound would lag behind for good.
const MOST: u32 = AHEAD * 5 / 2;

/// How much silence goes before the next sound when `waiting` frames are still to be played. `None`: better without that sound.
fn silence(waiting: u32) -> Option<u32> {
    match waiting {
        0 => Some(AHEAD),
        n if n > MOST => None,
        _ => Some(0),
    }
}

/// The output that is in use.
struct Speaker {
    all: IMMDeviceEnumerator,
    id: String,
    client: IAudioClient,
    render: IAudioRenderClient,
}
impl Speaker {
    fn new() -> windows::core::Result<Speaker> {
        unsafe {
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let d = all.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
            let client: IAudioClient = d.Activate(CLSCTX_ALL, None)?;
            let f =
                WAVEFORMATEX { wFormatTag: WAVE_FORMAT_PCM as u16, nChannels: 2, nSamplesPerSec: RATE, nAvgBytesPerSec: RATE * FRAME as u32, nBlockAlign: FRAME as u16, wBitsPerSample: 16, cbSize: 0 };
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, 10_000_000, 0, &f, None)?;
            let render = client.GetService()?;
            client.Start()?;
            Ok(Speaker { id: crate::util::take(d.GetId()?), all, client, render })
        }
    }
    /// Still the one in use?
    fn current(&self) -> bool {
        unsafe { self.all.GetDefaultAudioEndpoint(eRender, eMultimedia).and_then(|d| d.GetId()) }.is_ok_and(|id| crate::util::take(id) == self.id)
    }
    fn play(&self, sound: &[u8]) -> windows::core::Result<()> {
        unsafe {
            let Some(quiet) = silence(self.client.GetCurrentPadding()?) else { return Ok(()) };
            if quiet > 0 {
                self.render.GetBuffer(quiet)?;
                self.render.ReleaseBuffer(quiet, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
            }
            let n = (sound.len() / FRAME) as u32;
            let to = self.render.GetBuffer(n)?;
            std::ptr::copy_nonoverlapping(sound.as_ptr(), to, n as usize * FRAME);
            self.render.ReleaseBuffer(n, 0)
        }
    }
}

/// Play the sound of the phone here until nobody wants it any more or the line breaks.
fn sound(phone: &str, wanted: &dyn Fn() -> bool, heard: &mut dyn FnMut()) -> Result<()> {
    let mut s = session(phone, "video=false control=false audio_codec=raw")?;
    if take::<4>(&mut s.line)? != *b"\0raw" {
        return Err(ErrorKind::Unsupported.into());
    }
    let mut speaker = Speaker::new()?;
    heard();
    let mut looked = Instant::now();
    while wanted() {
        // When it was recorded, and how much there is.
        let head = take::<12>(&mut s.line)?;
        let n = u32::from_be_bytes([head[8], head[9], head[10], head[11]]) as usize;
        if n > 1 << 16 {
            return Err(ErrorKind::InvalidData.into());
        }
        let packet = take_all(&mut s.line, n)?;
        if looked.elapsed() > Duration::from_secs(1) {
            looked = Instant::now();
            if !speaker.current() {
                speaker = Speaker::new()?;
            }
        }
        if speaker.play(&packet).is_err() {
            // Headphones were pulled out, for example.
            speaker = Speaker::new()?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// There was no phone to be heard.
    Never,
    /// It was there, and did not come back.
    Lost,
    /// Nobody wants it any more.
    Done,
}
/// How long a phone may be gone before it is given up.
const PATIENCE: Duration = Duration::from_secs(30);

/// The sound of the phone, also after a short break in the Wi-Fi. `tell` says whether it can be heard.
pub fn play(wanted: &dyn Fn() -> bool, tell: &dyn Fn(bool)) -> End {
    if !ready() {
        return End::Never;
    }
    let mut last: Option<Instant> = None;
    while wanted() {
        let mut heard = false;
        let _ = phone(Duration::from_secs(3)).and_then(|p| {
            sound(&p, wanted, &mut || {
                heard = true;
                tell(true);
            })
        });
        if !wanted() {
            break;
        }
        if heard {
            last = Some(Instant::now());
            tell(false);
        }
        match last {
            None => return End::Never,
            Some(t) if t.elapsed() > PATIENCE => return End::Lost,
            Some(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    }
    End::Done
}

/// Something that listens to the phone for as long as it is wanted.
pub(super) struct Line(Mutex<(u32, Option<TcpStream>)>);
impl Line {
    pub const fn new() -> Line {
        Line(Mutex::new((0, None)))
    }
    /// The number of the last wish, and what is being listened to. Whoever has an older number is no longer wanted.
    fn get(&self) -> MutexGuard<'_, (u32, Option<TcpStream>)> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub fn wanted(&self, turn: u32) -> bool {
        self.get().0 == turn
    }
    pub fn cut(&self) -> u32 {
        let mut l = self.get();
        l.0 += 1;
        if let Some(s) = l.1.take() {
            let _ = s.shutdown(Shutdown::Both);
        }
        l.0
    }
    /// Keep hold of a stream, if it is still wanted. It may say nothing for days.
    pub fn hold(&self, turn: u32, s: &TcpStream) -> Result<()> {
        s.set_read_timeout(None)?;
        let ear = s.try_clone()?;
        let mut l = self.get();
        if l.0 != turn {
            return Err(ErrorKind::Interrupted.into());
        }
        l.1 = Some(ear);
        Ok(())
    }
    /// Say something to what is being listened to.
    pub fn tell(&self, b: &[u8]) {
        if let Some(s) = &mut self.get().1 {
            let _ = s.write_all(b);
        }
    }
    /// Until there is a phone.
    pub fn wait(&self, turn: u32) -> Result<String> {
        let mut all = devices()?;
        self.hold(turn, &all)?;
        loop {
            if let Some(p) = first(&answer(&mut all)?) {
                return Ok(p);
            }
        }
    }
    /// Listen, and begin again whenever that ends.
    pub fn keep(&'static self, name: &str, listen: impl Fn(u32) -> Result<()> + Send + 'static) {
        let turn = self.cut();
        if !ready() {
            return;
        }
        thread(name, move || {
            let mut pause = 2;
            while self.wanted(turn) {
                let began = Instant::now();
                let _ = listen(turn);
                if !self.wanted(turn) {
                    break;
                }
                // A phone that will not have it is asked less and less often.
                pause = if began.elapsed() > Duration::from_secs(10) { 2 } else { (pause * 2).min(300) };
                std::thread::sleep(Duration::from_secs(pause));
            }
        });
    }
}

/// Copied text goes back and forth on it.
static BOARD: Line = Line::new();
/// What both have, so that it does not go round in circles. `None` while nothing can be sent.
static BOTH: Mutex<Option<String>> = Mutex::new(None);
fn both() -> MutexGuard<'static, Option<String>> {
    BOTH.lock().unwrap_or_else(PoisonError::into_inner)
}
/// More than this the phone does not take.
const LONGEST: usize = (1 << 18) - 64;

/// From now on `post` gets what is copied on the phone, and [`send`] gives it what is copied here.
pub fn share(post: Post<String>) {
    *both() = None;
    BOARD.keep("phone clipboard", move |turn| {
        let heard = listen(turn, &post);
        if BOARD.wanted(turn) {
            *both() = None;
        }
        heard
    });
}
pub fn unshare() {
    BOARD.cut();
    *both() = None;
}
fn listen(turn: u32, post: &Post<String>) -> Result<()> {
    let phone = BOARD.wait(turn)?;
    let mut s = session(&phone, "video=false audio=false control=true clipboard_autosync=true")?;
    BOARD.hold(turn, &s.line)?;
    *both() = Some(String::new());
    loop {
        let Some(t) = copied(&mut s.line)?.filter(|t| !t.is_empty()) else { continue };
        if BOARD.wanted(turn) && both().replace(t.clone()).as_ref() != Some(&t) {
            post(t);
        }
    }
}
/// The next message of the phone, if it is about copied text.
fn copied(s: &mut impl Read) -> Result<Option<String>> {
    match take::<1>(s)?[0] {
        0 => {
            let n = u32::from_be_bytes(take(s)?) as usize;
            if n > 1 << 18 {
                return Err(ErrorKind::InvalidData.into());
            }
            Ok(Some(String::from_utf8_lossy(&take_all(s, n)?).into_owned()))
        }
        // It has got what we sent.
        1 => take::<8>(s).map(|_| None),
        _ => Err(ErrorKind::InvalidData.into()),
    }
}
/// The message that puts text on the clipboard of the phone, without pasting it anywhere.
fn message(t: &str) -> Vec<u8> {
    let mut m = vec![9];
    m.extend([0; 8]);
    m.push(0);
    m.extend((t.len() as u32).to_be_bytes());
    m.extend(t.as_bytes());
    m
}
/// Something was copied here. Nothing happens without a phone.
pub fn send(t: &str) {
    let mut b = both();
    if t.is_empty() || t.len() > LONGEST || b.as_deref().is_none_or(|b| b == t) {
        return;
    }
    let Some(mut s) = BOARD.get().1.as_ref().and_then(|s| s.try_clone().ok()) else { return };
    *b = Some(t.into());
    drop(b);
    let m = message(t);
    thread("to the phone", move || {
        let _ = s.write_all(&m);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_phone_that_lets_us_in_counts() {
        assert_eq!(first("emulator-5554\tdevice\nadb-R5-x._adb-tls-connect._tcp\toffline\n"), None);
        assert_eq!(first("emulator-5554\tdevice\nabc\tunauthorized\n10.0.0.2:4000\tdevice\n").as_deref(), Some("10.0.0.2:4000"));
        assert_eq!(first(""), None);
    }
    #[test]
    fn answers_say_how_long_they_are() {
        assert_eq!(answer(&mut &b"0005hellorest"[..]).unwrap(), "hello");
        assert!(answer(&mut &b"zzzz"[..]).is_err() && answer(&mut &b"0009short"[..]).is_err());
    }
    #[test]
    fn text_goes_both_ways() {
        let from = [&[0, 0, 0, 0, 3][..], "né".as_bytes(), &[1, 0, 0, 0, 0, 0, 0, 0, 7]].concat();
        let mut from = &from[..];
        assert_eq!(copied(&mut from).unwrap().as_deref(), Some("né"));
        assert_eq!(copied(&mut from).unwrap(), None);
        assert!(copied(&mut from).is_err() && copied(&mut &[0, 255, 0, 0, 0][..]).is_err());
        assert_eq!(message("né"), [&[9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3][..], "né".as_bytes()].concat());
    }
    /// Listens for a moment and sends nothing.
    #[test]
    #[ignore = "needs a paired phone"]
    fn a_phone_shares_its_clipboard() {
        assert!(ready());
        share(std::sync::Arc::new(|_| {}));
        let began = Instant::now();
        while both().is_none() && began.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        println!("open after {:?}", began.elapsed());
        std::thread::sleep(Duration::from_secs(3));
        assert!(both().is_some());
        unshare();
    }
    /// Opens the output and plays what the phone plays, for a few seconds.
    #[test]
    #[ignore = "needs a paired phone"]
    fn a_phone_is_heard() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let (began, told) = (Instant::now(), std::cell::RefCell::new(vec![]));
        let end = play(&|| began.elapsed() < Duration::from_secs(6), &|on| told.borrow_mut().push((on, began.elapsed())));
        println!("{end:?} {:?}", told.borrow());
        assert_eq!(end, End::Done);
        assert!(told.borrow().len() == 1);
    }
    #[test]
    fn sound_neither_stutters_nor_lags() {
        assert_eq!((silence(0), silence(1), silence(MOST), silence(MOST + 1)), (Some(AHEAD), Some(0), Some(0), None));
    }
}
