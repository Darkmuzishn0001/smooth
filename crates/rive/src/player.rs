//! `smooth-rive.dll`: its functions, and owners for what they hand out.
use std::ffi::{c_char, c_void, CStr, CString};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, NonNull};
use std::sync::OnceLock;
use windows::core::{s, Interface, PCSTR, PCWSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::System::LibraryLoader::*;

/// The `VERSION` in player.cpp these signatures belong to.
const VERSION: u32 = 1;

type Tell = extern "C" fn(*mut c_void, u32, *const c_char);

/// Declares the table of functions and how it is filled.
macro_rules! functions {
    ($($field:ident = $name:literal: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        #[allow(clippy::type_complexity)]
        pub struct Player { $($field: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)* }
        impl Player {
            /// # Safety
            /// `dll` must be the player these signatures were written for.
            unsafe fn bind(dll: HMODULE) -> Option<Player> {
                Some(Player { $($field: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "C" fn($($arg),*) $(-> $ret)?>(GetProcAddress(dll, s!($name))?),)* })
            }
        }
    };
}
functions! {
    open = "smooth_rive_open": fn(*mut c_void) -> *mut c_void;
    close = "smooth_rive_close": fn(*mut c_void);
    play = "smooth_rive_play": fn(*mut c_void, *const u8, usize, *const c_char, *const c_char, bool) -> *mut c_void;
    drop = "smooth_rive_drop": fn(*mut c_void);
    size = "smooth_rive_size": fn(*const c_void, *mut f32, *mut f32);
    advance = "smooth_rive_advance": fn(*mut c_void, f32) -> bool;
    draw = "smooth_rive_draw": fn(*mut c_void, *mut c_void, u32, u32, u32, u32, f32) -> bool;
    pointer = "smooth_rive_pointer": fn(*mut c_void, u32, f32, f32) -> bool;
    scroll = "smooth_rive_scroll": fn(*mut c_void, f32, f32, f32, f32) -> bool;
    number = "smooth_rive_number": fn(*mut c_void, *const c_char, f32) -> bool;
    switch = "smooth_rive_bool": fn(*mut c_void, *const c_char, bool) -> bool;
    fire = "smooth_rive_fire": fn(*mut c_void, *const c_char) -> bool;
    color = "smooth_rive_color": fn(*mut c_void, *const c_char, u32) -> bool;
    text = "smooth_rive_text": fn(*mut c_void, *const c_char, *const c_char) -> bool;
    image = "smooth_rive_image": fn(*mut c_void, *const c_char, *const u8, usize) -> bool;
    events = "smooth_rive_events": fn(*const c_void, Tell, *mut c_void);
    describe = "smooth_rive_describe": fn(*const c_void, Tell, *mut c_void);
}

impl Player {
    /// Loaded once and kept: Rive leaves threads and tables behind that do not survive unloading.
    pub fn load(folder: &Path) -> Option<&'static Player> {
        static PLAYER: OnceLock<Option<Player>> = OnceLock::new();
        PLAYER
            .get_or_init(|| {
                let path = std::path::absolute(folder.join("smooth-rive.dll")).ok()?;
                let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
                // SAFETY: the version is asked before any other function is trusted.
                unsafe {
                    // The full path, and Windows' own folder for what it needs: never the current folder.
                    let dll = LoadLibraryExW(PCWSTR(path.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
                    let version: unsafe extern "C" fn() -> u32 = std::mem::transmute(GetProcAddress(dll, PCSTR(c"smooth_rive_version".as_ptr().cast()))?);
                    (version() == VERSION).then(|| Player::bind(dll)).flatten()
                }
            })
            .as_ref()
    }
    pub fn stage(&'static self, device: &ID3D11Device) -> Option<Stage> {
        // SAFETY: a live device; the player takes its own reference.
        Some(Stage { player: self, it: NonNull::new(unsafe { (self.open)(device.as_raw()) })? })
    }
}

/// The player's half of a graphics device.
pub struct Stage {
    player: &'static Player,
    it: NonNull<c_void>,
}

impl Stage {
    pub fn play(&self, riv: &[u8], artboard: Option<&str>, machine: Option<&str>, stretch: bool) -> Option<Actor> {
        let name = |n: Option<&str>| n.map(CString::new).transpose().ok();
        let (artboard, machine) = (name(artboard)?, name(machine)?);
        let raw = |n: &Option<CString>| n.as_ref().map_or(null(), |n| n.as_ptr());
        // SAFETY: the bytes and names are only read during the call.
        let it = unsafe { (self.player.play)(self.it.as_ptr(), riv.as_ptr(), riv.len(), raw(&artboard), raw(&machine), stretch) };
        Some(Actor { player: self.player, it: NonNull::new(it)? })
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        // SAFETY: handed out by `open`, given back once.
        unsafe { (self.player.close)(self.it.as_ptr()) }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pointer {
    Move,
    Down,
    Up,
    Leave,
}

/// Something a file contains.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Fact {
    Artboard(String),
    /// Of the artboard before it.
    Machine(String),
    /// Of the state machine playing.
    Input(String),
    /// Of the view model of the artboard playing: its type and name.
    Property(&'static str, String),
}

/// An artboard of the player's. Must go before the stage it plays on: `Act` sees to it.
pub struct Actor {
    player: &'static Player,
    it: NonNull<c_void>,
}

extern "C" fn listen(to: *mut c_void, kind: u32, name: *const c_char) {
    // SAFETY: `to` is the list `gather` passes along, `name` a string that lives during the call.
    let (list, name) = unsafe { (&mut *(to as *mut Vec<(u32, String)>), CStr::from_ptr(name)) };
    list.push((kind, name.to_string_lossy().into_owned()));
}

// SAFETY, for all of these: `it` is live, on the thread that made it, and strings and bytes are only
// read during the call.
impl Actor {
    pub fn size(&self) -> (f32, f32) {
        let (mut w, mut h) = (0.0, 0.0);
        unsafe { (self.player.size)(self.it.as_ptr(), &mut w, &mut h) };
        (w, h)
    }
    pub fn advance(&self, seconds: f32) -> bool {
        unsafe { (self.player.advance)(self.it.as_ptr(), seconds) }
    }
    pub fn draw(&self, to: &ID3D11Texture2D, at: (u32, u32), size: (u32, u32), scale: f32) -> bool {
        unsafe { (self.player.draw)(self.it.as_ptr(), to.as_raw(), at.0, at.1, size.0, size.1, scale) }
    }
    pub fn pointer(&self, what: Pointer, x: f32, y: f32) -> bool {
        unsafe { (self.player.pointer)(self.it.as_ptr(), what as u32, x, y) }
    }
    pub fn scroll(&self, x: f32, y: f32, dx: f32, dy: f32) -> bool {
        unsafe { (self.player.scroll)(self.it.as_ptr(), x, y, dx, dy) }
    }
    pub fn number(&self, name: &str, v: f32) -> bool {
        self.named(name, |n| unsafe { (self.player.number)(self.it.as_ptr(), n, v) })
    }
    pub fn switch(&self, name: &str, v: bool) -> bool {
        self.named(name, |n| unsafe { (self.player.switch)(self.it.as_ptr(), n, v) })
    }
    pub fn fire(&self, name: &str) -> bool {
        self.named(name, |n| unsafe { (self.player.fire)(self.it.as_ptr(), n) })
    }
    pub fn color(&self, name: &str, v: u32) -> bool {
        self.named(name, |n| unsafe { (self.player.color)(self.it.as_ptr(), n, v) })
    }
    pub fn text(&self, name: &str, v: &str) -> bool {
        self.named(name, |n| self.named(v, |v| unsafe { (self.player.text)(self.it.as_ptr(), n, v) }))
    }
    pub fn image(&self, name: &str, file: &[u8]) -> bool {
        self.named(name, |n| unsafe { (self.player.image)(self.it.as_ptr(), n, file.as_ptr(), file.len()) })
    }
    pub fn events(&self) -> Vec<String> {
        self.gather(self.player.events).into_iter().map(|(_, name)| name).collect()
    }
    pub fn describe(&self) -> Vec<Fact> {
        const TYPES: [&str; 8] = ["none", "text", "number", "switch", "colour", "list", "choice", "trigger"];
        let fact = |(kind, name)| match kind {
            1 => Fact::Artboard(name),
            2 => Fact::Machine(name),
            3 => Fact::Input(name),
            k => Fact::Property(TYPES.get((k as usize).wrapping_sub(16)).unwrap_or(&"other"), name),
        };
        self.gather(self.player.describe).into_iter().map(fact).collect()
    }
    fn gather(&self, from: unsafe extern "C" fn(*const c_void, Tell, *mut c_void)) -> Vec<(u32, String)> {
        let mut list: Vec<(u32, String)> = Vec::new();
        unsafe { from(self.it.as_ptr(), listen, (&raw mut list).cast()) };
        list
    }
    fn named(&self, name: &str, call: impl FnOnce(*const c_char) -> bool) -> bool {
        CString::new(name).is_ok_and(|n| call(n.as_ptr()))
    }
}

impl Drop for Actor {
    fn drop(&mut self) {
        // SAFETY: handed out by `play`, given back once.
        unsafe { (self.player.drop)(self.it.as_ptr()) }
    }
}
