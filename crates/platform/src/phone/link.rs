//! How a phone gets here in the first place: the tools for it, pairing with a code that the phone scans, and our small app on it.
use super::files::place;
use super::wifi::{answer, ask, phone, ready, to};
use crate::util::{data_dir, sha256, thread};
use crate::{web, Post};
use std::io::{Error, ErrorKind, Read, Result};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};
use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

/// Everything that is needed lies in the package its authors make for Windows, `adb` of Google included.
const PACKAGE: &str = "https://github.com/Genymobile/scrcpy/releases/download/v5.2/scrcpy-win64-v5.2.zip";
const SUM: &str = "f5f70ed1f7fa09577f1b6d79743623bfd52f325c5e4d3c37eec6771d8234e0fa";
const SIZE: usize = 11_573_683;
/// For whoever is asked first.
pub const MEGABYTES: usize = SIZE.div_ceil(1_000_000);
/// What we take out of it. The last one is what `ready` looks for.
const TOOLS: [&str; 5] = ["LICENSE.txt", "AdbWinApi.dll", "AdbWinUsbApi.dll", "scrcpy-server", "adb.exe"];

/// See `copy/build.sh`.
const COPY: &[u8] = include_bytes!("../../phone/copy.apk");
const COPY_THERE: &str = "/data/local/tmp/smooth-copy.apk";

/// How long a code can be scanned.
const PATIENCE: Duration = Duration::from_secs(300);

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Step {
    /// Nobody has looked yet.
    #[default]
    Unknown,
    /// The tools are not here.
    Bare,
    Fetching(f32),
    /// The tools are here, and no phone is.
    Alone,
    /// What a code for the phone says.
    Code(String),
    Pairing,
    /// What it is called, and whether our app is on it.
    Here(String, bool),
    /// Our app is being put on it.
    Installing,
    Failed(Why),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Nothing could be fetched.
    Offline,
    /// It is not what its authors have published.
    Wrong,
    /// The tools could not be put in their place, or do not run.
    Tools,
    /// The phone did not want to.
    Refused,
}

/// The number of the last thing that was asked for. What is older says nothing any more.
static TURN: AtomicU32 = AtomicU32::new(0);
fn begin(name: &str, post: Post<Step>, f: impl FnOnce(&dyn Fn() -> bool, &dyn Fn(Step)) -> Option<Step> + Send + 'static) {
    let turn = TURN.fetch_add(1, Relaxed) + 1;
    let wanted = move || TURN.load(Relaxed) == turn;
    thread(name, move || {
        let tell = |s: Step| {
            if wanted() {
                post(s);
            }
        };
        if let Some(s) = f(&wanted, &tell) {
            tell(s);
        }
    });
}
/// Nobody looks at it any more.
pub fn stop() {
    TURN.fetch_add(1, Relaxed);
}

/// Find out how things are.
pub fn look(post: Post<Step>) {
    begin("phone link", post, |_, tell| {
        if !ready() {
            return Some(Step::Bare);
        }
        if phone(Duration::ZERO).is_err() {
            tell(Step::Alone);
        }
        // One that is paired needs a moment when `adb` has only just been started.
        Some(here(Duration::from_secs(8)))
    });
}
fn here(patience: Duration) -> Step {
    let Ok(p) = phone(patience) else { return Step::Alone };
    let name = ["settings get global device_name", "getprop ro.product.model"].into_iter().filter_map(|c| says(&p, c).ok());
    let name = name.map(|n| n.trim().to_string()).find(|n| !n.is_empty() && n != "null").unwrap_or_default();
    Step::Here(name, says(&p, "pm path smooth.copy").is_ok_and(|t| t.starts_with("package:")))
}
fn says(phone: &str, command: &str) -> Result<String> {
    let mut b = vec![];
    ask(&[&to(phone), &format!("shell:{command}")])?.take(1 << 16).read_to_end(&mut b)?;
    Ok(String::from_utf8_lossy(&b).into_owned())
}

/// Fetch the tools, if they are exactly what we know, and put them in their place.
pub fn fetch(post: Post<Step>) {
    begin("phone tools", post, |wanted, tell| {
        tell(Step::Fetching(0.0));
        let mut told = 0;
        let got = web::fetch(PACKAGE, SIZE, |n| {
            let p = n * 100 / SIZE;
            if p > told {
                told = p;
                tell(Step::Fetching(p as f32 / 100.0));
            }
        });
        let Ok(b) = got else { return Some(Step::Failed(Why::Offline)) };
        if sha256(&b) != SUM {
            return Some(Step::Failed(Why::Wrong));
        }
        if !wanted() {
            return None;
        }
        if unpack(&b, &data_dir().join("phone")).is_err() || !ready() {
            return Some(Step::Failed(Why::Tools));
        }
        tell(Step::Alone);
        Some(here(Duration::from_secs(5)))
    });
}
/// Put the tools of a package into a folder.
fn unpack(package: &[u8], dir: &Path) -> Result<()> {
    let part = dir.join("new");
    let _ = std::fs::remove_dir_all(&part);
    std::fs::create_dir_all(&part)?;
    let done = (|| {
        let zip = part.join("package.zip");
        std::fs::write(&zip, package)?;
        // Windows brings a program that reads these.
        let tar = PathBuf::from(std::env::var_os("SystemRoot").ok_or(ErrorKind::NotFound)?).join(r"System32\tar.exe");
        let mut c = Command::new(tar);
        c.arg("-xf").arg(&zip).arg("-C").arg(&part).args(["--strip-components", "1"]).args(TOOLS.map(|t| format!("*/{t}")));
        let ok = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW.0).status()?;
        if !ok.success() {
            return Err(Error::other("tar"));
        }
        TOOLS.iter().try_for_each(|t| std::fs::rename(part.join(t), dir.join(t)))
    })();
    let _ = std::fs::remove_dir_all(&part);
    done
}

/// Show the phone a code, and pair with the one that has scanned it.
pub fn pair(post: Post<Step>) {
    begin("phone pairing", post, |wanted, tell| {
        // It starts `adb`, if that does not run.
        let _ = phone(Duration::ZERO);
        let (Some(name), Some(secret)) = (random(8), random(12)) else { return Some(Step::Failed(Why::Tools)) };
        let name = format!("smooth-{name}");
        tell(Step::Code(format!("WIFI:T:ADB;S:{name};P:{secret};;")));
        let until = Instant::now() + PATIENCE;
        let at = loop {
            let seen = ask(&["host:mdns:services"]).and_then(|mut s| answer(&mut s));
            match seen {
                Ok(all) => {
                    if let Some(at) = waiting(&all, &name) {
                        break at;
                    }
                }
                Err(_) if phone(Duration::ZERO).is_err_and(|e| e.kind() != ErrorKind::TimedOut) => return Some(Step::Failed(Why::Tools)),
                Err(_) => {}
            }
            std::thread::sleep(Duration::from_millis(400));
            if !wanted() {
                return None;
            }
            if Instant::now() > until {
                return Some(here(Duration::ZERO));
            }
        };
        tell(Step::Pairing);
        let said = ask(&[&format!("host:pair:{secret}:{at}")]).and_then(|mut s| answer(&mut s));
        if !said.is_ok_and(|t| t.starts_with("Successfully")) {
            return Some(Step::Failed(Why::Refused));
        }
        // From now on they find each other by themselves.
        Some(here(Duration::from_secs(40)))
    });
}
/// Where the phone with this name waits to be paired, in a list of what is in the network.
fn waiting(all: &str, name: &str) -> Option<String> {
    all.lines().find_map(|l| {
        let mut l = l.split('\t').map(str::trim);
        (l.next()? == name && l.next()?.starts_with("_adb-tls-pairing._tcp")).then(|| l.next().map(str::to_string))?
    })
}
/// So many letters and digits that nobody can guess.
fn random(n: usize) -> Option<String> {
    const OF: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut b = vec![0u8; n];
    unsafe { BCryptGenRandom(None, &mut b, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.is_ok().then(|| b.iter().map(|b| OF[*b as usize % OF.len()] as char).collect())
}

/// Put our app on the phone, which adds *Copy* to its window for sharing.
pub fn add_copy(post: Post<Step>) {
    begin("phone app", post, |_, tell| {
        tell(Step::Installing);
        let put = || -> Result<bool> {
            let p = phone(Duration::from_secs(3))?;
            place(&p, &mut &COPY[..], COPY_THERE)?;
            let s = ask(&[&to(&p), &format!("shell:pm install -r {COPY_THERE} 2>&1; rm -f {COPY_THERE}")])?;
            // The phone may look at it first, or ask.
            s.set_read_timeout(Some(Duration::from_secs(90)))?;
            let mut t = String::new();
            s.take(1 << 16).read_to_string(&mut t)?;
            Ok(t.contains("Success"))
        };
        Some(if put().unwrap_or(false) { here(Duration::from_secs(3)) } else { Step::Failed(Why::Refused) })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_phone_that_has_scanned_our_code_is_paired() {
        let all = "adb-R5-x\t_adb-tls-connect._tcp\t10.0.0.7:4100\nsmooth-abc\t_adb-tls-connect._tcp\t10.0.0.8:1\nstudio-x\t_adb-tls-pairing._tcp\t10.0.0.9:2\nsmooth-abc\t_adb-tls-pairing._tcp.\t10.0.0.7:39001\n";
        assert_eq!(waiting(all, "smooth-abc").as_deref(), Some("10.0.0.7:39001"));
        assert_eq!(waiting(all, "smooth-abd"), None);
        assert_eq!(waiting("smooth-abc\t_adb-tls-pairing._tcp", "smooth-abc"), None);
    }
    #[test]
    fn secrets_are_new_each_time() {
        let (a, b) = (random(12).unwrap(), random(12).unwrap());
        assert!(a.len() == 12 && a != b && a.bytes().all(|b| b.is_ascii_alphanumeric()));
    }
    #[test]
    fn what_is_no_package_leaves_nothing_behind() {
        let dir = std::env::temp_dir().join(format!("smooth-link-{}", std::process::id()));
        assert!(unpack(b"no package", &dir).is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// Needs a phone that is connected, and puts our app on it.
    #[test]
    #[ignore]
    fn a_phone_gets_our_app() {
        let (tx, rx) = std::sync::mpsc::channel();
        add_copy(std::sync::Arc::new(move |s| tx.send(s).unwrap()));
        assert_eq!(rx.recv().unwrap(), Step::Installing);
        let here = rx.recv().unwrap();
        assert!(matches!(&here, Step::Here(name, true) if !name.is_empty()), "{here:?}");
    }
    /// Fetches twelve megabytes.
    #[test]
    #[ignore]
    fn the_package_is_still_the_one_we_know() {
        let b = web::fetch(PACKAGE, SIZE, |_| {}).unwrap();
        assert_eq!((b.len(), sha256(&b).as_str()), (SIZE, SUM));
        let dir = std::env::temp_dir().join(format!("smooth-package-{}", std::process::id()));
        unpack(&b, &dir).unwrap();
        let mut all: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        all.sort();
        assert_eq!(all, ["AdbWinApi.dll", "AdbWinUsbApi.dll", "LICENSE.txt", "adb.exe", "scrcpy-server"]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
