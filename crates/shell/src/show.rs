//! Icons made in Rive: `icons.riv` in the data folder, one artboard for each, by name. Whatever has
//! none there, or everything when there is no such file, looks as it always did.
//!
//! They play on a thread of their own, so that nothing in such a file can hold up the interface. It
//! sends finished pictures, and waits for the next request when nothing moves.
use crate::jobs::{Link, Msg};
use smooth_compose::Bitmap;
use smooth_core::color::{Color, Palette};
use smooth_core::Rect;
use smooth_rive::{Act, Fact, Theatre};
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant, SystemTime};
use windows::Win32::Graphics::Dwm::DwmFlush;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Plays {
    /// For as long as it is on show.
    On,
    /// When it appears. From then on it is a picture.
    Once,
    /// Never: how it looks in the end.
    Still,
}

/// An icon and what it is told. The same one always ends up looking the same.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Role {
    name: &'static str,
    plays: Plays,
    day: bool,
    dark: bool,
    text: u32,
    accent: u32,
}
impl Role {
    pub fn new(name: &'static str, plays: Plays, day: bool, pal: &Palette) -> Role {
        let argb = |c: Color| u32::from_be_bytes([c.a, c.r, c.g, c.b].map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
        Role { name, plays, day, dark: pal.dark, text: argb(pal.text), accent: argb(pal.accent) }
    }
    pub fn still(&self) -> Role {
        Role { plays: Plays::Still, ..self.clone() }
    }
}

/// A place in a view where an icon plays.
#[derive(Clone, PartialEq, Debug)]
pub struct Scene {
    pub r: Rect,
    pub role: Role,
}

/// Width and height in pixels.
pub type Size = (u32, u32);

enum Ask {
    Play(u32, Role, Size),
    Stop(u32),
}
pub enum Said {
    /// The artboards of the file, from the show of this number.
    Names(u32, HashSet<String>),
    /// What one looks like now. `last`: no other follows.
    Picture { id: u32, size: Size, bgra: Vec<u8>, last: bool },
}

fn number() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.fetch_add(1, Relaxed)
}
fn stamp(path: &Path) -> Option<SystemTime> {
    path.metadata().and_then(|m| m.modified()).ok()
}

/// The file with the icons, and the way to the thread that plays them.
pub struct Show {
    id: u32,
    path: PathBuf,
    made: Option<SystemTime>,
    /// Not there until the file has been read, which nobody waits for.
    names: OnceCell<HashSet<String>>,
    to: Sender<Ask>,
    /// What each is seen as before its first picture: how it ends, or begins if it goes on.
    known: RefCell<HashMap<(Role, Size), Rc<Bitmap>>>,
}
impl Show {
    pub fn open(path: PathBuf, link: Link) -> Rc<Show> {
        let (to, asks) = channel();
        let s = Show { id: number(), made: stamp(&path), path, names: OnceCell::new(), to, known: Default::default() };
        let (id, path) = (s.id, s.path.clone());
        let _ = std::thread::Builder::new().name("rive".into()).spawn(move || stage(id, &path, &asks, |s| link.send(Msg::Show(s))));
        Rc::new(s)
    }
    /// The file is not the one that was read.
    pub fn old(&self) -> bool {
        stamp(&self.path) != self.made
    }
    /// Returns whether they are this show's.
    pub fn names(&self, id: u32, names: HashSet<String>) -> bool {
        id == self.id && self.names.set(names).is_ok()
    }
    pub fn has(&self, name: &str) -> bool {
        self.names.get().is_some_and(|n| n.contains(name))
    }
}

/// An icon on show. It stops when this goes.
pub struct Playing {
    show: Rc<Show>,
    id: u32,
    role: Role,
    size: Size,
    pub picture: Option<Rc<Bitmap>>,
}
impl Playing {
    pub fn new(show: &Rc<Show>, role: Role, size: Size) -> Playing {
        let picture = show.known.borrow().get(&(role.clone(), size)).cloned();
        let id = number();
        if picture.is_none() || role.plays == Plays::On {
            let _ = show.to.send(Ask::Play(id, role.clone(), size));
        }
        Playing { show: show.clone(), id, role, size, picture }
    }
    pub fn is(&self, show: &Rc<Show>, role: &Role, size: Size) -> bool {
        Rc::ptr_eq(&self.show, show) && self.role == *role && self.size == size
    }
    /// Returns whether the picture is of this one.
    pub fn take(&mut self, id: u32, b: &Rc<Bitmap>, last: bool) -> bool {
        if id != self.id {
            return false;
        }
        if last || self.role.plays == Plays::On && self.picture.is_none() {
            let mut known = self.show.known.borrow_mut();
            // Every change of colours leaves some behind.
            if known.len() >= 64 {
                known.clear();
            }
            known.insert((self.role.clone(), self.size), b.clone());
        }
        self.picture = Some(b.clone());
        true
    }
}
impl Drop for Playing {
    fn drop(&mut self) {
        let _ = self.show.to.send(Ask::Stop(self.id));
    }
}

/// What does not come to rest by itself is stopped after so many seconds, its own or real ones.
const LONG: f32 = 4.0;
/// Sixty pictures a second, however many the screen shows.
const STEP: Duration = Duration::from_millis(15);
/// The player is kept so long after the last icon, as another often follows.
const KEEP: Duration = Duration::from_secs(5);

struct Live {
    id: u32,
    role: Role,
    size: Size,
    act: Act,
    born: Instant,
    last: Instant,
    played: f32,
}
impl Live {
    fn new(house: &Rc<Theatre>, file: &[u8], id: u32, role: Role, size: Size) -> Option<Live> {
        let act = Act::new(house, file, Some(role.name), None, false)?;
        // Only what the artboard has a property for takes effect.
        act.color("color", role.text);
        act.color("accent", role.accent);
        act.switch("dark", role.dark);
        act.switch("day", role.day);
        act.step(0.0);
        Some(Live { id, role, size, act, born: Instant::now(), last: Instant::now(), played: 0.0 })
    }
    fn step(&mut self, seconds: f32) {
        self.act.step(seconds);
        self.played += seconds;
    }
    fn over(&self) -> bool {
        self.role.plays != Plays::On && (!self.act.moving() || self.played >= LONG || self.born.elapsed().as_secs_f32() >= LONG)
    }
    /// `None` when it cannot go on.
    fn picture(&self) -> Option<Said> {
        let bgra = self.act.pixels(self.size.0, self.size.1, 1.0).ok()?;
        Some(Said::Picture { id: self.id, size: self.size, bgra, last: self.over() })
    }
}

/// Wait until the screen shows its next picture, or about as long when there is none.
fn beat() {
    let t = Instant::now();
    // SAFETY: only waits.
    if unsafe { DwmFlush() }.is_err() || t.elapsed() < Duration::from_micros(200) {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The thread that plays, until nobody can ask any more.
fn stage(show: u32, path: &Path, asks: &Receiver<Ask>, tell: impl Fn(Said)) -> Option<()> {
    let file = std::fs::read(path).ok()?;
    let exe = std::env::current_exe().ok()?;
    let open = || Theatre::open(exe.parent()?, false);
    let mut house = open();
    let facts = Act::new(house.as_ref()?, &file, None, None, false)?.describe();
    tell(Said::Names(show, facts.into_iter().filter_map(|f| if let Fact::Artboard(n) = f { Some(n) } else { None }).collect()));
    let mut acts: Vec<Live> = vec![];
    let mut wanted: VecDeque<(u32, Role, Size)> = VecDeque::new();
    loop {
        let busy = !wanted.is_empty() || acts.iter().any(|a| a.act.moving());
        let mut ask = if busy {
            match asks.try_recv() {
                Err(TryRecvError::Disconnected) => return None,
                a => a.ok(),
            }
        } else if house.is_some() && acts.is_empty() {
            match asks.recv_timeout(KEEP) {
                Err(RecvTimeoutError::Timeout) => {
                    house = None;
                    continue;
                }
                a => Some(a.ok()?),
            }
        } else {
            Some(asks.recv().ok()?)
        };
        while let Some(a) = ask {
            match a {
                Ask::Play(id, role, size) => wanted.push_back((id, role, size)),
                Ask::Stop(id) => {
                    acts.retain(|a| a.id != id);
                    wanted.retain(|w| w.0 != id);
                }
            }
            ask = asks.try_recv().ok();
        }
        // One at a time, so that those already playing go on.
        if let Some((id, role, size)) = wanted.pop_front() {
            if house.as_ref().is_none_or(|h| h.lost()) {
                acts.clear();
                house = open();
            }
            let Some(mut a) = house.as_ref().and_then(|h| Live::new(h, &file, id, role, size)) else { continue };
            while a.role.plays == Plays::Still && !a.over() {
                a.step(1.0 / 30.0);
            }
            let Some(p) = a.picture() else { continue };
            if let Said::Picture { bgra, last: true, .. } = &p {
                // Several hours often have the same weather.
                wanted.retain(|w| {
                    let same = w.1 == a.role && w.2 == size;
                    if same {
                        tell(Said::Picture { id: w.0, size, bgra: bgra.clone(), last: true });
                    }
                    !same
                });
            }
            tell(p);
            if !a.over() {
                a.last = Instant::now();
                acts.push(a);
            }
        } else if busy {
            beat();
        }
        let start = Instant::now();
        acts.retain_mut(|a| {
            let gone = start.saturating_duration_since(a.last);
            if !a.act.moving() || gone < STEP {
                return true;
            }
            a.last = start;
            // After a pause it goes on where it was.
            a.step(gone.as_secs_f32().min(0.1));
            let p = a.picture();
            let on = p.is_some() && !a.over();
            p.into_iter().for_each(&tell);
            on
        });
        // Whatever a file asks for, half of the time belongs to others.
        let took = start.elapsed();
        if took > STEP / 2 {
            std::thread::sleep(took);
        }
    }
}
