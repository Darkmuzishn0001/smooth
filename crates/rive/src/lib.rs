//! Plays .riv files into pictures.
//!
//! The playing is done by Rive's own player, a few megabytes of C++ in `smooth-rive.dll` (see
//! `player/`). It is not part of the program: it is loaded the first time something is to be
//! played, and when the file is not there nothing is played and nothing else changes.
mod player;
pub use player::{Fact, Pointer};

use player::{Actor, Player, Stage};
use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use windows::core::Result;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;

/// Rive draws with shaders, so it needs a device of its own. `card`: the graphics card's.
fn device(card: bool) -> Result<ID3D11Device> {
    let kind = if card { D3D_DRIVER_TYPE_HARDWARE } else { D3D_DRIVER_TYPE_WARP };
    let mut dev = None;
    // SAFETY: plain call; `dev` outlives it.
    unsafe { D3D11CreateDevice(None, kind, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, Some(&[D3D_FEATURE_LEVEL_11_1]), D3D11_SDK_VERSION, Some(&mut dev), None, None)? };
    dev.ok_or_else(windows::core::Error::empty)
}

/// What everything that plays shares. Drop the last of it, and what the player held is given back.
pub struct Theatre {
    stage: Stage,
    device: ID3D11Device,
}

impl Theatre {
    /// `None` without `smooth-rive.dll` in that folder, or where the player cannot draw. `card`: on
    /// the graphics card, which takes some 60 MB and only pays off for large pictures.
    pub fn open(folder: &Path, card: bool) -> Option<Rc<Theatre>> {
        let device = device(card).ok()?;
        Some(Rc::new(Theatre { stage: Player::load(folder)?.stage(&device)?, device }))
    }
    /// The graphics device is gone, and all that was played on it: open another.
    pub fn lost(&self) -> bool {
        // SAFETY: a live COM object.
        unsafe { self.device.GetDeviceRemovedReason().is_err() }
    }
}

/// One artboard, playing.
pub struct Act {
    actor: Actor,
    house: Rc<Theatre>,
    moving: Cell<bool>,
}

impl Act {
    /// `artboard` and `machine`: `None` for the ones the file starts with. `stretch`: the artboard's
    /// layout follows the size of the picture; otherwise it is shown whole, centred.
    pub fn new(house: &Rc<Theatre>, riv: &[u8], artboard: Option<&str>, machine: Option<&str>, stretch: bool) -> Option<Act> {
        Some(Act { actor: house.stage.play(riv, artboard, machine, stretch)?, house: house.clone(), moving: Cell::new(true) })
    }
    /// The size it was drawn at, in units.
    pub fn size(&self) -> (f32, f32) {
        self.actor.size()
    }
    /// Something happens by itself, so `step` wants calling every frame. When false, nothing does
    /// until a value is set or the pointer comes by, and nothing needs to run.
    pub fn moving(&self) -> bool {
        self.moving.get()
    }
    /// Move on by so many seconds. Take a picture after it, also when it was the last step.
    pub fn step(&self, seconds: f32) {
        self.moving.set(self.actor.advance(seconds));
    }
    /// A picture of `w`×`h` pixels, premultiplied BGRA. `scale`: pixels to a unit, for artboards that stretch.
    pub fn pixels(&self, w: u32, h: u32, scale: f32) -> Result<Vec<u8>> {
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let none = windows::core::Error::empty;
        // SAFETY: the mapped rows are read within the size the texture was made with.
        unsafe {
            let (mut target, mut read) = (None, None);
            self.house.device.CreateTexture2D(&desc, None, Some(&mut target))?;
            (desc.Usage, desc.BindFlags, desc.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32);
            self.house.device.CreateTexture2D(&desc, None, Some(&mut read))?;
            let (target, read) = (target.ok_or_else(none)?, read.ok_or_else(none)?);
            if !self.actor.draw(&target, (0, 0), (w, h), scale) {
                return Err(none());
            }
            let gpu = self.house.device.GetImmediateContext()?;
            gpu.CopyResource(&read, &target);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            gpu.Map(&read, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for y in 0..h as usize {
                out.extend_from_slice(std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), w as usize * 4));
            }
            gpu.Unmap(&read, 0);
            Ok(out)
        }
    }
    /// The pointer, in pixels of the last picture. True when something in it took notice.
    pub fn pointer(&self, what: Pointer, x: f32, y: f32) -> bool {
        self.woken(self.actor.pointer(what, x, y))
    }
    /// The wheel, in pixels the content is to move.
    pub fn scroll(&self, x: f32, y: f32, dx: f32, dy: f32) -> bool {
        self.woken(self.actor.scroll(x, y, dx, dy))
    }
    /// Set a property of the artboard's view model (`weather/rain` reaches into a nested one), or an
    /// input of the state machine in files made before those. False when there is none of that name.
    pub fn number(&self, name: &str, v: f32) -> bool {
        self.woken(self.actor.number(name, v))
    }
    pub fn switch(&self, name: &str, v: bool) -> bool {
        self.woken(self.actor.switch(name, v))
    }
    pub fn fire(&self, name: &str) -> bool {
        self.woken(self.actor.fire(name))
    }
    /// ARGB.
    pub fn color(&self, name: &str, v: u32) -> bool {
        self.woken(self.actor.color(name, v))
    }
    /// Text, or one of a list's choices by its name.
    pub fn text(&self, name: &str, v: &str) -> bool {
        self.woken(self.actor.text(name, v))
    }
    /// A PNG, JPEG or WebP file.
    pub fn image(&self, name: &str, file: &[u8]) -> bool {
        self.woken(self.actor.image(name, file))
    }
    /// The names of the events the last step fired.
    pub fn events(&self) -> Vec<String> {
        self.actor.events()
    }
    /// What the file has to offer, for whoever puts it to use.
    pub fn describe(&self) -> Vec<Fact> {
        self.actor.describe()
    }
    fn woken(&self, by: bool) -> bool {
        if by {
            self.moving.set(true);
        }
        by
    }
}
