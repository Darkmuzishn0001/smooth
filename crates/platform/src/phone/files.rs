//! Pictures and other files on their way to the phone, and new screenshots on their way here.
use super::wifi::{ask, phone, take, take_all, to, Line};
use crate::{vault, Post};
use std::io::{BufRead, BufReader, Cursor, Error, ErrorKind, Read, Result, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Where the gallery of the phone finds them.
const PICTURES: &str = "/sdcard/Pictures/Smooth";
const OTHERS: &str = "/sdcard/Download";

fn ending(name: &str) -> String {
    name.rsplit_once('.').map(|e| e.1.to_lowercase()).unwrap_or_default()
}
fn folder(name: &str) -> &'static str {
    match ending(name).as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "heif" | "avif" | "bmp" | "mp4" | "mov" | "mkv" | "webm" | "m4v" | "avi" | "3gp" => PICTURES,
        _ => OTHERS,
    }
}
/// A word for the shell of the phone, whatever is in it.
pub(super) fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}
/// A name that is not among `there`, so that nothing on the phone is written over. Case makes no difference to Android.
pub(super) fn free(name: &str, there: &str) -> String {
    let used = |n: &str| there.lines().any(|l| l.to_lowercase() == n.to_lowercase());
    let (stem, end) = name.rsplit_once('.').filter(|(stem, _)| !stem.is_empty()).map_or((name, String::new()), |(s, e)| (s, format!(".{e}")));
    std::iter::once(name.to_string()).chain((1..).map(|n| format!("{stem} ({n}){end}"))).find(|n| !used(n)).unwrap_or_default()
}
/// What a command on the phone says.
fn says(phone: &str, command: &str) -> Result<String> {
    let mut s = ask(&[&to(phone), &format!("exec:{command}")])?;
    let mut b = vec![];
    s.read_to_end(&mut b)?;
    Ok(String::from_utf8_lossy(&b).into_owned())
}

/// Send what is in `from` as the file `path`, piece by piece, as `adb push` does.
fn upload(line: &mut (impl Read + Write), from: &mut impl Read, path: &str) -> Result<()> {
    let head = |what: &[u8; 4], n: usize| [&what[..], &(n as u32).to_le_bytes()].concat();
    // 0644, an ordinary file.
    let whole = format!("{path},33188");
    line.write_all(&[head(b"SEND", whole.len()), whole.into_bytes()].concat())?;
    let mut piece = vec![0; 64 * 1024];
    loop {
        let n = from.read(&mut piece)?;
        if n == 0 {
            break;
        }
        line.write_all(&head(b"DATA", n))?;
        line.write_all(&piece[..n])?;
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    line.write_all(&head(b"DONE", now as usize))?;
    let (answer, n) = (take::<4>(line)?, u32::from_le_bytes(take(line)?) as usize);
    if answer == *b"OKAY" {
        return Ok(());
    }
    Err(Error::other(String::from_utf8_lossy(&take_all(line, n.min(4096))?).into_owned()))
}

/// Put a program on the phone, all of it at once: another one may be starting from the same file.
pub(super) fn place(phone: &str, from: &mut impl Read, path: &str) -> Result<()> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let part = format!("{path}.{}-{}", std::process::id(), COUNT.fetch_add(1, Relaxed));
    upload(&mut ask(&[&to(phone), "sync:"])?, from, &part)?;
    says(phone, &format!("mv -f {} {}", quote(&part), quote(path))).map(drop)
}
/// All files in a folder and the folders in it, with what comes after `name` on the phone. Links are left alone: they may go round
/// in circles.
fn within(path: &Path, name: String, all: &mut Vec<(PathBuf, String)>) -> Result<()> {
    if !path.is_dir() {
        all.push((path.into(), name));
        return Ok(());
    }
    for e in std::fs::read_dir(path)? {
        let e = e?;
        if !e.file_type()?.is_symlink() {
            within(&e.path(), format!("{name}/{}", e.file_name().to_string_lossy()), all)?;
        }
    }
    Ok(())
}
/// How much of something has gone by.
pub(super) struct Meter {
    pub total: u64,
    done: u64,
    said: Option<(u8, Instant)>,
}
impl Meter {
    pub fn new(total: u64) -> Meter {
        Meter { total, done: 0, said: None }
    }
    /// So much more. The percent, if it is time to say so: a few times a second. It is not complete before somebody says so.
    pub fn add(&mut self, n: usize) -> Option<u8> {
        self.done += n as u64;
        let now = (self.done.saturating_mul(100) / self.total.max(1)).min(99) as u8;
        let new = self.said.is_none_or(|(p, at)| p != now && at.elapsed() > Duration::from_millis(250));
        new.then(|| self.said = Some((now, Instant::now()))).map(|_| now)
    }
}
/// What is read from it is counted.
struct Counted<'a, R>(R, &'a mut Meter, &'a mut dyn FnMut(u8));
impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, b: &mut [u8]) -> Result<usize> {
        let n = self.0.read(b)?;
        if let Some(p) = self.1.add(n) {
            self.2(p);
        }
        Ok(n)
    }
}
/// From here on the phone has a notification, too, with how far it is.
pub(super) const LARGE: u64 = 10 << 20;
/// Show that notification, about `title`, with what is going on and what it says at the end. See `Notice.java`.
fn notice(phone: &str, title: &str, words: &[String; 2]) -> Result<TcpStream> {
    super::media::bring(phone)?;
    let mut s = ask(&[&to(phone), &super::media::run("Notice", "")])?;
    for t in [title, &words[0], &words[1]] {
        let t: String = t.chars().take(200).collect();
        s.write_all(&[&(t.len() as u16).to_be_bytes(), t.as_bytes()].concat())?;
    }
    Ok(s)
}
/// Put copies of these files and folders on the phone. `title` and `words` are for its notification, and `told` hears how many
/// percent are on their way.
pub fn give(files: &[String], title: &str, words: &[String; 2], told: impl Fn(u8)) -> Result<()> {
    let phone = phone(Duration::from_secs(3))?;
    let (mut all, mut names) = (vec![], String::new());
    for f in files.iter().map(Path::new) {
        let name = f.file_name().unwrap_or_default().to_string_lossy();
        let folder = if f.is_dir() { OTHERS } else { folder(&name) };
        // Those that are about to go there count as well.
        let name = free(&name, &(says(&phone, &format!("ls -a {} 2>/dev/null", quote(folder)))? + "\n" + &names));
        names += &format!("{name}\n");
        within(f, format!("{folder}/{name}"), &mut all)?;
    }
    let mut meter = Meter::new(all.iter().filter_map(|a| std::fs::metadata(&a.0).ok()).map(|m| m.len()).sum());
    // It can do without.
    let mut shown = (meter.total > LARGE).then(|| notice(&phone, title, words).ok()).flatten();
    let mut say = |percent| {
        told(percent);
        if shown.as_mut().is_some_and(|s| s.write_all(&[b'P', percent]).is_err()) {
            shown = None;
        }
    };
    for (from, to_path) in all {
        let mut line = ask(&[&to(&phone), "sync:"])?;
        // A large file may take the phone a while to put away.
        line.set_read_timeout(Some(Duration::from_secs(60)))?;
        match vault::ours(&from.to_string_lossy()) {
            true => upload(&mut line, &mut Counted(Cursor::new(vault::read(from)?), &mut meter, &mut say), &to_path)?,
            false => upload(&mut line, &mut Counted(std::fs::File::open(from)?, &mut meter, &mut say), &to_path)?,
        }
    }
    if let Some(mut s) = shown {
        // It ends with the connection, and has something left to say.
        crate::util::thread("phone notice", move || drop(s.write_all(b"D").and_then(|_| s.read_to_end(&mut vec![]))));
    }
    Ok(())
}

static SHOTS: Line = Line::new();
/// Larger than any screen.
const LARGEST: u64 = 60 << 20;

/// From now on `post` gets every new screenshot of the phone, as the bytes of a file.
pub fn watch(post: Post<Vec<u8>>) {
    SHOTS.keep("phone screenshots", move |turn| look(turn, &post));
}
pub fn unwatch() {
    SHOTS.cut();
}
fn look(turn: u32, post: &Post<Vec<u8>>) -> Result<()> {
    let phone = SHOTS.wait(turn)?;
    // Told when one is complete: written and closed, or given its final name. Nothing runs on the phone until then.
    let s = ask(&[&to(&phone), "shell:inotifyd - $(for d in DCIM Pictures; do [ -d /sdcard/$d/Screenshots ] && echo /sdcard/$d/Screenshots:wm; done)"])?;
    SHOTS.hold(turn, &s)?;
    let mut last = String::new();
    for l in BufReader::new(s).lines() {
        let Some(path) = shot(&l?) else { continue };
        if path != last && SHOTS.wanted(turn) {
            if let Ok(b) = fetch(&phone, &path) {
                last = path;
                post(b);
            }
        }
    }
    Err(ErrorKind::UnexpectedEof.into())
}
/// The picture a line tells about. While it is being written, its name begins with a dot.
fn shot(line: &str) -> Option<String> {
    let mut l = line.trim_end_matches(['\r', '\n']).splitn(3, '\t');
    let (_, dir, name) = (l.next()?, l.next()?, l.next()?);
    (!name.starts_with('.') && matches!(ending(name).as_str(), "png" | "jpg" | "jpeg")).then(|| format!("{dir}/{name}"))
}
fn fetch(phone: &str, path: &str) -> Result<Vec<u8>> {
    let s: TcpStream = ask(&[&to(phone), &format!("exec:cat {}", quote(path))])?;
    let mut b = vec![];
    s.take(LARGEST).read_to_end(&mut b)?;
    (!b.is_empty()).then_some(b).ok_or_else(|| ErrorKind::NotFound.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nothing_on_the_phone_is_written_over() {
        assert_eq!(free("a.png", ""), "a.png");
        assert_eq!(free("a.png", "A.PNG\na (1).png\n"), "a (2).png");
        assert_eq!(free("notes", "notes\n"), "notes (1)");
        assert_eq!(free(".env", ".env\n"), ".env (1)");
    }
    #[test]
    fn pictures_and_videos_go_to_the_gallery() {
        assert_eq!((folder("Trip.JPG"), folder("clip.mp4"), folder("bill.pdf"), folder("png")), (PICTURES, PICTURES, OTHERS, OTHERS));
    }
    #[test]
    fn names_cannot_run_anything() {
        assert_eq!(quote("it's $(rm) `x`"), r"'it'\''s $(rm) `x`'");
    }
    #[test]
    fn only_finished_screenshots_count() {
        assert_eq!(shot("w\t/sdcard/DCIM/Screenshots\tShot 1.jpg\r").as_deref(), Some("/sdcard/DCIM/Screenshots/Shot 1.jpg"));
        for l in ["w\t/sdcard/DCIM/Screenshots\t.pending-17-Shot.jpg", "w\t/sdcard/DCIM/Screenshots\tclip.mp4", "w\t/sdcard", ""] {
            assert_eq!(shot(l), None, "{l}");
        }
    }
    /// What goes out, and what is answered.
    struct Both(Vec<u8>, Cursor<Vec<u8>>);
    impl Read for Both {
        fn read(&mut self, b: &mut [u8]) -> Result<usize> {
            self.1.read(b)
        }
    }
    impl Write for Both {
        fn write(&mut self, b: &[u8]) -> Result<usize> {
            self.0.write(b)
        }
        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }
    #[test]
    fn files_go_out_in_pieces() {
        let mut line = Both(vec![], Cursor::new(b"OKAY\0\0\0\0".to_vec()));
        upload(&mut line, &mut &vec![7; 70_000][..], "/a").unwrap();
        let out = &line.0;
        assert_eq!(out[..16], *b"SEND\x08\0\0\0/a,33188");
        assert_eq!(out[16..24], *b"DATA\0\0\x01\0");
        assert_eq!(out[24 + 65_536..32 + 65_536], *b"DATA\x70\x11\0\0");
        assert_eq!(out[out.len() - 8..out.len() - 4], *b"DONE");
        let mut line = Both(vec![], Cursor::new(b"FAIL\x04\0\0\0full".to_vec()));
        assert_eq!(upload(&mut line, &mut &b"x"[..], "/a").unwrap_err().to_string(), "full");
    }
    #[test]
    fn what_goes_by_is_counted_but_not_told_all_the_time() {
        let (mut m, mut told) = (Meter::new(200), vec![]);
        for _ in 0..4 {
            Counted(&[1u8; 50][..], &mut m, &mut |p| told.push(p)).read_exact(&mut [0; 50]).unwrap();
        }
        assert_eq!(told, [25], "the others came at once");
        m.said = Some((75, Instant::now() - Duration::from_secs(1)));
        assert_eq!((m.add(0), m.add(0)), (Some(99), None));
        assert_eq!(Meter::new(0).add(0), Some(0));
    }
    #[test]
    fn folders_go_with_all_that_is_in_them() {
        let top = std::env::temp_dir().join(format!("smooth-within-{}", std::process::id()));
        std::fs::create_dir_all(top.join("b")).unwrap();
        std::fs::write(top.join("a.txt"), "a").unwrap();
        std::fs::write(top.join("b").join("c.txt"), "c").unwrap();
        let mut all = vec![];
        within(&top, "/x/t (1)".into(), &mut all).unwrap();
        let mut names: Vec<_> = all.into_iter().map(|a| a.1).collect();
        names.sort();
        std::fs::remove_dir_all(&top).unwrap();
        assert_eq!(names, ["/x/t (1)/a.txt", "/x/t (1)/b/c.txt"]);
    }
    /// Leaves nothing behind either.
    #[test]
    #[ignore = "needs a paired phone"]
    fn a_phone_says_how_far_a_large_file_is() {
        let name = "smooth large test.bin";
        let here = std::env::temp_dir().join(name);
        std::fs::write(&here, vec![7; 60 << 20]).unwrap();
        let p = phone(Duration::from_secs(3)).unwrap();
        let notes = || says(&p, "dumpsys notification --noredact | grep -A 45 'NotificationRecord.*pkg=com.android.shell' | grep -E 'android.(title|text|progress)='").unwrap();
        let (told, seen, began) = (std::cell::RefCell::new(vec![]), std::cell::RefCell::new(String::new()), Instant::now());
        let words = ["Sending".to_string(), "Sent".to_string()];
        give(&[here.to_string_lossy().into_owned()], name, &words, |n| {
            told.borrow_mut().push((n, began.elapsed().as_millis()));
            if n > 40 && seen.borrow().is_empty() {
                *seen.borrow_mut() = notes();
            }
        })
        .unwrap();
        println!("{:?} in {:?}\n{}", told.borrow(), began.elapsed(), seen.borrow());
        std::thread::sleep(Duration::from_secs(1));
        let after = notes();
        // Another one takes it away.
        drop(notice(&p, "", &words));
        says(&p, &format!("rm {}", quote(&format!("{OTHERS}/{name}")))).unwrap();
        std::fs::remove_file(&here).unwrap();
        std::thread::sleep(Duration::from_secs(1));
        println!("then {after}\nand last {}", notes());
        assert!(seen.borrow().contains("android.progress=") && after.contains("(Sent)") && !notes().contains(name));
    }
    /// Leaves nothing behind.
    #[test]
    #[ignore = "needs a paired phone"]
    fn a_phone_gets_a_file() {
        let name = "smooth test, it's (a) file.txt";
        let here = std::env::temp_dir().join(name);
        let text = "né ".repeat(50_000);
        std::fs::write(&here, &text).unwrap();
        let (p, there) = (phone(Duration::from_secs(3)).unwrap(), format!("{OTHERS}/{name}"));
        give(&[here.to_string_lossy().into_owned()], name, &["".into(), "".into()], |_| {}).unwrap();
        let back = fetch(&p, &there);
        says(&p, &format!("rm {}", quote(&there))).unwrap();
        std::fs::remove_file(&here).unwrap();
        assert!(back.unwrap() == text.as_bytes());
    }
}
