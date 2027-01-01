//! Pictures, videos and other files that are copied on the phone. Android shows them only to who reads the clipboard, so a
//! small program of ours does that there, see `Copied.java`, and sends what is in them.
use super::files::{free, place, quote, Meter, LARGE};
use super::wifi::{ask, take, take_all, to, Line, ON_PHONE};
use crate::util::data_dir;
use crate::Post;
use std::io::{BufReader, Error, ErrorKind, Read, Result, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PROGRAM: &[u8] = include_bytes!("../../phone/copied.jar");
const THERE: &str = "/data/local/tmp/smooth-copied.jar";
/// How long they stay here, unless somebody keeps them.
const DAYS: u64 = 7;

#[derive(Clone, Debug, PartialEq)]
pub enum Copy {
    /// Something large is on its way.
    Coming(Coming),
    /// Something else was copied in the meantime.
    Over,
    Here(Vec<PathBuf>),
    /// The phone did not let us have it.
    Failed,
}

/// What it is called, and how many percent are here, if the phone knows how much it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Coming {
    pub name: String,
    pub percent: Option<u8>,
}

static MEDIA: Line = Line::new();

/// From now on `post` gets every file that is copied on the phone. A notification there says `words` while a large one is on its
/// way, and when it has arrived.
pub fn watch(words: [String; 2], post: Post<Copy>) {
    let words = words.map(|w| quote(&w)).join(" ");
    MEDIA.keep("phone media", move |turn| listen(turn, &words, &post));
}
pub fn unwatch() {
    MEDIA.cut();
}
fn folder() -> PathBuf {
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
    loop {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let dir = folder().join(stamp.to_string());
        let got = receive(&mut s, &dir, &|c| post(Copy::Coming(c)));
        match got {
            Ok(Some(all)) if MEDIA.wanted(turn) => post(if all.is_empty() { Copy::Failed } else { Copy::Here(all) }),
            _ => {
                post(Copy::Over);
                let _ = std::fs::remove_dir_all(&dir);
                got?;
            }
        }
    }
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
/// The files of the next copy, put in `dir`. `None` if something else was copied before they were through.
fn receive(s: &mut impl Read, dir: &Path, told: &dyn Fn(Coming)) -> Result<Option<Vec<PathBuf>>> {
    if take::<1>(s)? != *b"C" {
        return Err(ErrorKind::InvalidData.into());
    }
    let (mut all, mut names) = (vec![], String::new());
    let count = u32::from_be_bytes(take(s)?);
    let total = u64::try_from(i64::from_be_bytes(take(s)?)).ok();
    let (mut meter, mut title, mut here) = (Meter::new(total.unwrap_or_default()), None, 0);
    for _ in 0..count {
        let n = u16::from_be_bytes(take(s)?) as usize;
        let name = free(&tame(&String::from_utf8_lossy(&take_all(s, n)?)), &names);
        let title = title.get_or_insert_with(|| if count > 1 { format!("{name} +{}", count - 1) } else { name.clone() });
        std::fs::create_dir_all(dir)?;
        let path = dir.join(&name);
        let mut f = std::fs::File::create(&path)?;
        let whole = loop {
            match i32::from_be_bytes(take(s)?) {
                0 => break true,
                n @ 1..=65_536 => {
                    f.write_all(&take_all(s, n as usize)?)?;
                    here += n as u64;
                    let large = here.max(meter.total) > LARGE;
                    if let Some(p) = large.then(|| meter.add(n as usize)).flatten() {
                        told(Coming { name: title.clone(), percent: total.map(|_| p) });
                    }
                }
                -1 => break false,
                _ => return Err(ErrorKind::InvalidData.into()),
            }
        };
        drop(f);
        if whole {
            names = format!("{names}{name}\n");
            all.push(path);
        } else {
            std::fs::remove_file(path)?;
        }
    }
    match &take::<1>(s)? {
        b"E" => Ok(Some(all)),
        b"X" => Ok(None),
        _ => Err(Error::from(ErrorKind::InvalidData)),
    }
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
    fn file(name: &str, pieces: &[&[u8]], end: i32) -> Vec<u8> {
        let mut b = [&(name.len() as u16).to_be_bytes()[..], name.as_bytes()].concat();
        for p in pieces {
            b.extend((p.len() as u32).to_be_bytes());
            b.extend(*p);
        }
        b.extend(end.to_be_bytes());
        b
    }
    #[test]
    fn files_arrive_whole_or_not_at_all() {
        let dir = std::env::temp_dir().join(format!("smooth-media-{}", std::process::id()));
        let s = [b"C\0\0\0\x03".to_vec(), (-1i64).to_be_bytes().to_vec(), file("a.jpg", &[b"on", b"e"], 0), file("A.jpg", &[b"two"], 0), file("c.mp4", &[b"half"], -1), b"E".to_vec()].concat();
        let all = receive(&mut &s[..], &dir, &|_| {}).unwrap().unwrap();
        let read: Vec<_> = all.iter().map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read(p).unwrap())).collect();
        let left = std::fs::read_dir(&dir).unwrap().count();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(read, [("a.jpg".to_string(), b"one".to_vec()), ("A (1).jpg".to_string(), b"two".to_vec())]);
        assert_eq!(left, 2);
        assert_eq!(receive(&mut &b"C\0\0\0\0\0\0\0\0\0\0\0\0X"[..], &dir, &|_| {}).unwrap(), None);
        assert!(receive(&mut &b"C\0\0\0\x01"[..], &dir, &|_| {}).is_err() && receive(&mut &b"?"[..], &dir, &|_| {}).is_err());
    }
    /// Takes what is on the clipboard of the phone, says only how large it is, and throws it away.
    #[test]
    fn it_is_told_how_much_of_something_large_is_here() {
        let dir = std::env::temp_dir().join(format!("smooth-large-{}", std::process::id()));
        let piece = vec![0; 65_536];
        let pieces = vec![&piece[..]; LARGE as usize / piece.len() + 1];
        for (size, percent) in [((pieces.len() * piece.len()) as i64, Some(0)), (-1, None)] {
            let s = [b"C\0\0\0\x01".to_vec(), size.to_be_bytes().to_vec(), file("a.mp4", &pieces, 0), b"E".to_vec()].concat();
            let told = std::cell::RefCell::new(vec![]);
            receive(&mut &s[..], &dir, &|c| told.borrow_mut().push(c)).unwrap();
            assert_eq!(told.borrow()[0], Coming { name: "a.mp4".into(), percent });
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    #[ignore = "needs a paired phone with a picture on its clipboard, and SMOOTH_HOME with the tools"]
    fn a_phone_hands_over_what_was_copied() {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        let post: Post<Copy> = std::sync::Arc::new(move |c| drop(tx.lock().unwrap().send(c)));
        let began = std::time::Instant::now();
        MEDIA.keep("trial", move |turn| listen(turn, "a b now", &post));
        let got = rx.recv_timeout(Duration::from_secs(20)).unwrap();
        unwatch();
        let Copy::Here(all) = std::iter::once(got).chain(rx).find(|c| !matches!(c, Copy::Coming(_))).unwrap() else { panic!("nothing came") };
        for p in &all {
            let b = std::fs::read(p).unwrap();
            println!("{} bytes, {:?}, {:?} after {:?}", b.len(), p.extension(), crate::image::decode(&b, 0).map(|p| (p.w, p.h)).ok(), began.elapsed());
        }
        std::fs::remove_dir_all(all[0].parent().unwrap()).unwrap();
    }
}
