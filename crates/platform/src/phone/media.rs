//! Pictures, videos and other files that are copied on the phone. Android shows them only to who reads the clipboard, so a
//! small program of ours does that there, see `Copied.java`. It tells what was copied, and sends what is in it once somebody
//! here wants it, see [`fetch`].
use super::files::{free, place, quote, Meter, LARGE};
use super::wifi::{ask, take, take_all, to, Line, ON_PHONE};
use crate::util::data_dir;
use crate::Post;
use std::fs::File;
use std::io::{BufReader, Error, ErrorKind, Read, Result, Write};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PROGRAM: &[u8] = include_bytes!("../../phone/copied.jar");
const THERE: &str = "/data/local/tmp/smooth-copied.jar";
/// How long they stay here, unless somebody keeps them.
const DAYS: u64 = 7;
/// So many copies can still be asked for.
const MOST: usize = 10;
/// For so long nothing may come before it is given up.
const PATIENCE: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq)]
pub enum Copy {
    /// These were copied, and will be there once they are fetched.
    Offered(Vec<String>),
    /// Something large is on its way.
    Coming(Coming),
    Here(Vec<String>),
    /// The phone did not let us have it.
    Failed,
    /// What was not fetched cannot be had any more.
    Gone,
}

/// What it is called, and how many percent are here, if the phone knows how much it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Coming {
    pub name: String,
    pub percent: Option<u8>,
}

static MEDIA: Line = Line::new();

#[derive(Clone, Copy, PartialEq)]
enum State {
    Waiting,
    Coming,
    Here,
}
/// What was copied there, and where it goes here.
struct Offer {
    id: u32,
    files: Vec<PathBuf>,
    total: Option<u64>,
    /// A small picture of the first one, as the bytes of a file.
    small: Vec<u8>,
    state: State,
    /// When the last piece of it came.
    heard: Instant,
}
static OFFERS: Mutex<Vec<Offer>> = Mutex::new(vec![]);
/// Something has come, or nothing will.
static NEWS: Condvar = Condvar::new();
fn offers() -> MutexGuard<'static, Vec<Offer>> {
    OFFERS.lock().unwrap_or_else(PoisonError::into_inner)
}
/// Whether one of these is still on the phone.
pub fn waits(files: &[String]) -> bool {
    offers().iter().any(|o| o.state != State::Here && files.iter().any(|f| o.has(f)))
}
/// A small picture of a file that is not here yet.
pub fn small(file: &str) -> Option<Vec<u8>> {
    offers().iter().find(|o| !o.small.is_empty() && o.files.first().is_some_and(|f| f == Path::new(file))).map(|o| o.small.clone())
}
/// Have those of these files brought that are still on the phone, and wait for them: not for the thread with the windows.
/// Whether none is missing.
pub fn fetch(files: &[String]) -> bool {
    let (mut all, mut asked) = (offers(), None);
    while let Some(o) = all.iter_mut().find(|o| o.state != State::Here && files.iter().any(|f| o.has(f))) {
        match o.state {
            // It was given up.
            State::Waiting if asked == Some(o.id) => return false,
            State::Waiting => {
                (o.state, o.heard) = (State::Coming, Instant::now());
                MEDIA.tell(&order(b'G', o.id));
            }
            _ if o.heard.elapsed() > PATIENCE => {
                o.state = State::Waiting;
                return false;
            }
            _ => {}
        }
        asked = Some(o.id);
        all = NEWS.wait_timeout(all, Duration::from_secs(1)).unwrap_or_else(PoisonError::into_inner).0;
    }
    drop(all);
    files.iter().all(|f| Path::new(f).exists())
}
impl Offer {
    fn has(&self, file: &str) -> bool {
        self.files.iter().any(|f| f == Path::new(file))
    }
    fn names(&self) -> Vec<String> {
        self.files.iter().map(|f| f.to_string_lossy().into_owned()).collect()
    }
    fn title(&self) -> String {
        let name = self.files.first().and_then(|f| f.file_name()).unwrap_or_default().to_string_lossy();
        if self.files.len() > 1 {
            format!("{name} +{}", self.files.len() - 1)
        } else {
            name.into()
        }
    }
}
/// G: send what has this number. X: nobody will ask for it any more.
fn order(what: u8, id: u32) -> Vec<u8> {
    [&[what], &id.to_be_bytes()[..]].concat()
}

/// From now on `post` gets every file that is copied on the phone. A notification there says `words` while a large one is on its
/// way, and when it has arrived.
pub fn watch(words: [String; 2], post: Post<Copy>) {
    let words = words.map(|w| quote(&w)).join(" ");
    MEDIA.keep("phone media", move |turn| listen(turn, &words, &post));
}
pub fn unwatch() {
    MEDIA.cut();
}
/// Where all of them go.
pub fn folder() -> PathBuf {
    data_dir().join("phone").join("copied")
}
/// Put our programs on the phone.
pub(super) fn bring(phone: &str) -> Result<()> {
    place(phone, &mut &PROGRAM[..], THERE)?;
    // The other ones may not have brought it yet.
    place(phone, &mut std::fs::File::open(super::wifi::tool("scrcpy-server"))?, ON_PHONE)
}
/// What starts one of them.
pub(super) fn run(program: &str, with: &str) -> String {
    format!("exec:CLASSPATH={THERE}:{ON_PHONE} exec app_process / smooth.{program} {with} 2>/dev/null")
}
fn listen(turn: u32, with: &str, post: &Post<Copy>) -> Result<()> {
    let phone = MEDIA.wait(turn)?;
    bring(&phone)?;
    let mut s = ask(&[&to(&phone), &run("Copied", with)])?;
    if take::<1>(&mut s)? != *b"H" {
        return Err(ErrorKind::Unsupported.into());
    }
    MEDIA.hold(turn, &s)?;
    let mut s = BufReader::with_capacity(1 << 17, s);
    let mut ear = Ear { dir: folder(), now: None };
    let end = loop {
        if let Err(e) = ear.hear(&mut s, &|c| post(c)) {
            break e;
        }
    };
    ear.drop_half();
    offers().retain(|o| o.state == State::Here);
    NEWS.notify_all();
    post(Copy::Gone);
    Err(end)
}

/// A name that Windows takes, whatever Android thinks of it.
fn tame(name: &str) -> String {
    let n: String = name.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    let n = n.trim().trim_end_matches(['.', ' ']);
    let stem = n.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || (stem.chars().count() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")));
    if n.is_empty() || device {
        return format!("_{n}");
    }
    n.into()
}
/// What comes at the moment.
struct Getting {
    id: u32,
    files: Vec<PathBuf>,
    title: String,
    total: Option<u64>,
    meter: Meter,
    here: u64,
    /// Which one it is, and as much of it as there is.
    at: usize,
    half: Option<File>,
    whole: Vec<String>,
}
struct Ear {
    dir: PathBuf,
    now: Option<Getting>,
}
impl Ear {
    /// The next thing the phone has to say.
    fn hear(&mut self, s: &mut impl Read, post: &dyn Fn(Copy)) -> Result<()> {
        let bad = || Error::from(ErrorKind::InvalidData);
        match &take::<1>(s)? {
            b"C" => {
                let id = u32::from_be_bytes(take(s)?);
                let total = u64::try_from(i64::from_be_bytes(take(s)?)).ok();
                let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
                let dir = self.dir.join(stamp.to_string());
                let (mut files, mut names) = (vec![], String::new());
                for _ in 0..u32::from_be_bytes(take(s)?) {
                    let n = u16::from_be_bytes(take(s)?) as usize;
                    let name = free(&tame(&String::from_utf8_lossy(&take_all(s, n)?)), &names);
                    names += &format!("{name}\n");
                    files.push(dir.join(name));
                }
                let n = u32::from_be_bytes(take(s)?) as usize;
                let small = take_all(s, Some(n).filter(|n| *n < 4 << 20).ok_or_else(bad)?)?;
                let new = Offer { id, files, total, small, state: State::Waiting, heard: Instant::now() };
                let names = new.names();
                let mut all = offers();
                all.push(new);
                let old = (all.len() > MOST).then(|| all.iter().position(|o| o.state != State::Coming)).flatten().map(|i| all.remove(i));
                drop(all);
                post(Copy::Offered(names));
                if let Some(o) = old.filter(|o| o.state == State::Waiting) {
                    MEDIA.tell(&order(b'X', o.id));
                    post(Copy::Gone);
                }
            }
            b"B" => {
                let id = u32::from_be_bytes(take(s)?);
                let all = offers();
                let o = all.iter().find(|o| o.id == id && o.state != State::Here);
                let (files, title, total) = o.map(|o| (o.files.clone(), o.title(), o.total)).unwrap_or_default();
                self.now = Some(Getting { id, files, title, total, meter: Meter::new(total.unwrap_or_default()), here: 0, at: 0, half: None, whole: vec![] });
            }
            b"P" => {
                let n = u32::from_be_bytes(take(s)?) as usize;
                let b = take_all(s, Some(n).filter(|n| *n <= 1 << 16).ok_or_else(bad)?)?;
                let g = self.now.as_mut().ok_or_else(bad)?;
                g.open()?;
                if let Some(f) = &mut g.half {
                    f.write_all(&b)?;
                }
                g.here += n as u64;
                if let Some(o) = offers().iter_mut().find(|o| o.id == g.id) {
                    o.heard = Instant::now();
                }
                let large = g.here.max(g.total.unwrap_or_default()) > LARGE;
                if let Some(p) = large.then(|| g.meter.add(n)).flatten() {
                    post(Copy::Coming(Coming { name: g.title.clone(), percent: g.total.map(|_| p) }));
                }
            }
            b"F" => {
                let whole = take::<1>(s)? == [1];
                let g = self.now.as_mut().ok_or_else(bad)?;
                // One with nothing in it is a file as well.
                g.open()?;
                g.half = None;
                if let Some(to) = g.files.get(g.at) {
                    if whole {
                        std::fs::rename(part(to), to)?;
                        g.whole.push(to.to_string_lossy().into_owned());
                    } else {
                        std::fs::remove_file(part(to))?;
                    }
                }
                g.at += 1;
            }
            b"E" => {
                let g = self.now.take().ok_or_else(bad)?;
                // What the phone cannot read now it will not be able to read later.
                if let Some(o) = offers().iter_mut().find(|o| o.id == g.id) {
                    o.state = State::Here;
                }
                NEWS.notify_all();
                post(if g.whole.is_empty() { Copy::Failed } else { Copy::Here(g.whole) });
            }
            _ => return Err(bad()),
        }
        Ok(())
    }
    /// The rest of it will not come.
    fn drop_half(&mut self) {
        if let Some(mut g) = self.now.take() {
            if let (Some(f), Some(to)) = (g.half.take(), g.files.get(g.at)) {
                drop(f);
                let _ = std::fs::remove_file(part(to));
            }
        }
    }
}
impl Getting {
    fn open(&mut self) -> Result<()> {
        if let (None, Some(to)) = (&self.half, self.files.get(self.at)) {
            std::fs::create_dir_all(to.parent().unwrap_or(to))?;
            self.half = Some(File::create(part(to))?);
        }
        Ok(())
    }
}
/// What a file is called until all of it is here.
fn part(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".part");
    name.into()
}

/// Throw away what has been here for a week, but nothing that is in `kept`.
pub fn tidy(kept: &[String]) {
    let old = |p: &Path| {
        let at = p.file_name()?.to_str()?.parse::<u64>().ok()?;
        SystemTime::now().duration_since(UNIX_EPOCH + Duration::from_millis(at)).ok()
    };
    for p in std::fs::read_dir(folder()).into_iter().flatten().flatten().map(|e| e.path()) {
        if old(&p).is_some_and(|age| age > Duration::from_secs(DAYS * 24 * 3600)) && !kept.iter().any(|k| Path::new(k).starts_with(&p)) {
            let _ = std::fs::remove_dir_all(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_from_a_phone_stay_in_their_folder() {
        for (from, want) in [("IMG_1.jpg", "IMG_1.jpg"), ("../../a?.png", ".._.._a_.png"), ("12:30 | x. ", "12_30 _ x"), ("con.txt", "_con.txt"), ("com1", "_com1"), ("..", "_"), ("", "_")] {
            assert_eq!(tame(from), want, "{from}");
        }
    }
    fn offer(id: u32, size: i64, names: &[&str]) -> Vec<u8> {
        let mut b = [b"C", &id.to_be_bytes()[..], &size.to_be_bytes(), &(names.len() as u32).to_be_bytes()].concat();
        for n in names {
            b.extend([&(n.len() as u16).to_be_bytes()[..], n.as_bytes()].concat());
        }
        [b, b"\0\0\0\x03jpg".to_vec()].concat()
    }
    fn file(pieces: &[&[u8]], whole: bool) -> Vec<u8> {
        let mut b: Vec<u8> = pieces.iter().flat_map(|p| [b"P", &(p.len() as u32).to_be_bytes()[..], p].concat()).collect();
        b.extend([b'F', whole as u8]);
        b
    }
    fn heard(ear: &mut Ear, b: &[u8]) -> Vec<Copy> {
        let (mut s, all) = (b, std::cell::RefCell::new(vec![]));
        while !s.is_empty() {
            ear.hear(&mut s, &|c| all.borrow_mut().push(c)).unwrap();
        }
        all.into_inner()
    }
    fn ear(name: &str) -> Ear {
        Ear { dir: std::env::temp_dir().join(format!("smooth-{name}-{}", std::process::id())), now: None }
    }
    #[test]
    fn files_come_when_they_are_wanted_whole_or_not_at_all() {
        let mut ear = ear("media");
        let told = heard(&mut ear, &offer(901, 9, &["a.jpg", "A.jpg", "c.mp4"]));
        let [Copy::Offered(names)] = &told[..] else { panic!("{told:?}") };
        assert!(!ear.dir.exists() && waits(names) && small(&names[0]).as_deref() == Some(b"jpg") && small(&names[1]).is_none());
        let wanted = names.clone();
        let paste = std::thread::spawn(move || (fetch(&wanted[..2]), fetch(&wanted)));
        while !offers().iter().any(|o| o.id == 901 && o.state == State::Coming) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let begin = [b"B", &901u32.to_be_bytes()[..]].concat();
        // Something else may be copied in the meantime.
        let all = [begin, file(&[b"on", b"e"], true), offer(902, 1, &["b.png"]), file(&[b"two"], true), file(&[b"half"], false), b"E".to_vec()].concat();
        let told = heard(&mut ear, &all);
        assert!(matches!(&told[..], [Copy::Offered(_), Copy::Here(h)] if h[..] == names[..2]), "{told:?}");
        assert_eq!(paste.join().unwrap(), (true, false), "the last one broke off");
        assert!(!waits(names) && names[1].ends_with("A (1).jpg"));
        assert_eq!((std::fs::read(&names[0]).unwrap(), std::fs::read(&names[1]).unwrap()), (b"one".to_vec(), b"two".to_vec()));
        assert_eq!(std::fs::read_dir(Path::new(&names[0]).parent().unwrap()).unwrap().count(), 2);
        std::fs::remove_dir_all(&ear.dir).unwrap();
        offers().retain(|o| !matches!(o.id, 901 | 902));
        assert!(ear.hear(&mut &b"?"[..], &|_| {}).is_err() && ear.hear(&mut &b"E"[..], &|_| {}).is_err());
    }
    #[test]
    fn it_is_told_how_much_of_something_large_is_here() {
        let mut ear = ear("large");
        let piece = vec![0; 65_536];
        let pieces = vec![&piece[..]; LARGE as usize / piece.len() + 1];
        for (id, size, percent) in [(911u32, (pieces.len() * piece.len()) as i64, Some(0)), (912, -1, None)] {
            let all = [offer(id, size, &["a.mp4"]), [b"B", &id.to_be_bytes()[..]].concat(), file(&pieces, true), b"E".to_vec()].concat();
            assert_eq!(heard(&mut ear, &all)[1], Copy::Coming(Coming { name: "a.mp4".into(), percent }));
        }
        std::fs::remove_dir_all(&ear.dir).unwrap();
        offers().retain(|o| !matches!(o.id, 911 | 912));
    }
    #[test]
    #[ignore = "needs a paired phone with a picture on its clipboard, and SMOOTH_HOME with the tools"]
    fn a_phone_hands_over_what_was_copied() {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        let post: Post<Copy> = std::sync::Arc::new(move |c| drop(tx.lock().unwrap().send(c)));
        let began = std::time::Instant::now();
        MEDIA.keep("trial", move |turn| listen(turn, "a b now", &post));
        let Copy::Offered(all) = rx.recv_timeout(Duration::from_secs(20)).unwrap() else { panic!("something else") };
        let small = small(&all[0]).unwrap_or_default();
        println!("{} files after {:?}, a small picture of {:?}", all.len(), began.elapsed(), crate::image::decode(&small, 0).map(|p| (p.w, p.h)).ok());
        assert!(all.iter().all(|f| !Path::new(f).exists()));
        let whole = fetch(&all);
        for p in &all {
            println!("{} bytes, {:?}, after {:?}", std::fs::metadata(p).map_or(0, |m| m.len()), Path::new(p).extension(), began.elapsed());
        }
        unwatch();
        std::fs::remove_dir_all(Path::new(&all[0]).parent().unwrap()).unwrap();
        assert!(whole);
    }
}
