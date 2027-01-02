//! A piece of glass together with what is in it. Painting happens only here; everything that
//! moves is handed to the compositor.
use crate::show::Playing;
use crate::state::{Act, Field, State, What};
use crate::ui::{draw_sprite, sunk, Ctx, Drawn, Out, Spot, Sprite, Ui};
use crate::views::{self, topic, Still};
use smooth_compose::glass::{dim, fade, go, put, scale, zoom, Line, Slide, Stroke};
use smooth_compose::parts::{glide, push, soft_edges, Caret, Frame, Lens, Marquee, Run, Verse, Wave};
use smooth_compose::play;
use smooth_compose::reading::reads_rtl;
use smooth_compose::tabs::{below, Tabs};
use smooth_compose::{Bitmap, Gfx, Glass, GlassStyle, Layer, Shape};
use smooth_core::color::Color;
use smooth_core::config::{Edge, Island};
use smooth_core::date::Date;
use smooth_core::start::{Target, Tile, Zone};
use smooth_core::{rect, Rect};
use smooth_motion::{Motion, Pair, Path, Spring};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::UI::Composition::*;
use windows_numerics::{Vector2, Vector3};

/// What painting needs to know.
pub struct Cx<'a> {
    pub gfx: &'a Rc<Gfx>,
    pub st: &'a State,
    pub motion: Motion,
    pub ctx: Ctx,
    pub scale: f32,
    pub lens: &'a Lens,
}

const TILE: f32 = 480.0;
/// Where strip `i` begins and how high it is. It ends on a whole pixel, or two strips would share one,
/// and what is translucent would show a line there.
fn strip(i: i32, total: f32, k: f32) -> (f32, f32) {
    let tile = tile(k);
    let y = i as f32 * tile;
    // A hair less than whole pixels, as layers round up.
    (y, (tile - 0.01 / k).min(total - y).max(1.0))
}
fn tile(k: f32) -> f32 {
    (TILE * k).round() / k
}
/// How long a list goes on after a finger has pushed it, in seconds: by then it has lost two thirds of its speed.
const PUSHED: f32 = 0.3;
/// How wide the edge is that a list can be dragged by.
const GRIP: f32 = 8.0;

pub fn px(r: Rect, k: f32) -> Rect {
    let (x, y) = ((r.x * k).round(), (r.y * k).round());
    rect(x, y, (r.right() * k).round() - x, (r.bottom() * k).round() - y)
}

/// One of the clickable places of a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Chrome(usize),
    Body(usize),
    /// In the list of the day.
    Day(usize),
}

/// Leave four units around the icon for the folder's shadow.
const DRAG_SIZE: f32 = views::start::ICON_SIZE + 8.0;

/// One small layer follows the pointer without repainting the grid. Losing capture drops it too.
pub struct DragIcon {
    host: ContainerVisual,
    layer: Layer,
}

impl DragIcon {
    pub fn grouping(&self, on: bool, motion: Motion) {
        let _ = fade(&self.layer.visual, None, if on { 0.0 } else { 0.85 }, motion.content_in(), Duration::ZERO);
    }

    pub fn move_to(&self, x: f32, y: f32, scale: f32) {
        let half = DRAG_SIZE / 2.0;
        let _ = self.layer.visual.SetOffset(Vector3 { X: ((x - half) * scale).round(), Y: ((y - half - 10.0) * scale).round(), Z: 0.0 });
    }
}

impl Drop for DragIcon {
    fn drop(&mut self) {
        let _ = self.host.Children().and_then(|c| c.Remove(&self.layer.visual));
    }
}

/// The scrolled part. It is painted in strips, and only the ones near the view exist.
struct Body {
    clip: ContainerVisual,
    scroller: ContainerVisual,
    strips: BTreeMap<i32, Layer>,
    /// Only during a drag. The tile and its label travel together in the scroller.
    pins: HashMap<Tile, (Layer, Rect, bool)>,
    hover: Frame,
    ring: Option<Frame>,
    focus: Option<Frame>,
    caret: Option<Caret>,
    /// The mark that shows how far down the list is.
    thumb: SpriteVisual,
    /// The pointer is at it, so it stays in sight and can be dragged.
    held: bool,
    area: Rect,
    total: f32,
    scroll: f32,
    /// What was brought into the middle last.
    centre: Option<Rect>,
    /// A finger has pushed it: when, from where, how fast, and how it comes to rest.
    pushed: Option<(Instant, f32, f32, Spring)>,
    /// Whose list it is, if it is the list of a day.
    day: Option<Date>,
    /// Read from right to left, so its mark is on the left.
    rtl: bool,
    out: Out,
}

/// What shows where the pointer is: a light, or a frame in a contrast theme.
fn hover(cx: &Cx, area: (f32, f32)) -> Result<Frame> {
    let pal = &cx.st.pal;
    match pal.edge {
        Some(_) => Frame::new(cx.gfx, area, (2.0 * cx.scale).round(), pal.accent),
        None => Frame::new(cx.gfx, area, 0.0, pal.glow),
    }
}

impl Body {
    fn new(cx: &Cx, host: &ContainerVisual, area: Rect, total: f32, day: Option<Date>) -> Result<Body> {
        let c = &cx.gfx.compositor;
        let k = cx.scale;
        let a = px(area, k);
        let clip = c.CreateContainerVisual()?;
        clip.SetOffset(Vector3 { X: a.x, Y: a.y, Z: 0.0 })?;
        clip.SetSize(Vector2 { X: a.w, Y: a.h })?;
        clip.SetClip(&c.CreateInsetClip()?)?;
        let scroller = c.CreateContainerVisual()?;
        clip.Children()?.InsertAtTop(&scroller)?;
        let hover = hover(cx, (a.w, total * k))?;
        scroller.Children()?.InsertAtTop(&hover.visual)?;
        let thumb = c.CreateSpriteVisual()?;
        thumb.SetBrush(&c.CreateColorBrushWithColor(smooth_compose::glass::ui_color(cx.st.pal.faint))?)?;
        thumb.SetOpacity(0.0)?;
        clip.Children()?.InsertAtTop(&thumb)?;
        host.Children()?.InsertAtTop(&clip)?;
        Ok(Body {
            clip,
            scroller,
            strips: BTreeMap::new(),
            pins: HashMap::new(),
            hover,
            ring: None,
            focus: None,
            caret: None,
            thumb,
            held: false,
            area,
            total,
            scroll: 0.0,
            centre: None,
            pushed: None,
            day,
            rtl: cx.st.rtl,
            out: Out::default(),
        })
    }
    fn paint(&mut self, cx: &Cx, w: &What, again: bool) -> Result<()> {
        let k = cx.scale;
        let tile = tile(k);
        let last = ((self.total / tile).ceil() as i32 - 1).max(0);
        // All that comes past on the way.
        let (top, end) = self.pushed.filter(|p| p.0.elapsed().as_secs() < 2).map_or((self.scroll, self.scroll), |p| (p.1.min(self.scroll), p.1.max(self.scroll)));
        let from = (((top - tile * 0.5) / tile).floor() as i32).clamp(0, last);
        let to = (((end + self.area.h + tile * 0.5) / tile).floor() as i32).clamp(0, last);
        let kids = self.scroller.Children()?;
        self.strips.retain(|i, l| {
            let keep = (from - !again as i32..=to + !again as i32).contains(i);
            if !keep {
                let _ = kids.Remove(&l.visual);
            }
            keep
        });
        for i in from..=to {
            if self.strips.contains_key(&i) && !again {
                continue;
            }
            let (y, h) = strip(i, self.total, k);
            let fresh = !self.strips.contains_key(&i);
            if fresh {
                self.strips.insert(i, cx.gfx.layer()?);
            }
            let l = &self.strips[&i];
            let out = &mut self.out;
            l.paint(self.area.w, h, k, |p| {
                p.inner(rect(0.0, -y, self.area.w, self.total), |p| {
                    let mut ui = Ui::new(p, cx.st, cx.ctx);
                    if self.day.is_some() {
                        views::day(&mut ui);
                    } else {
                        views::body(&mut ui, w);
                    }
                    *out = ui.done();
                })
            })?;
            if fresh {
                let top = (y * k).round();
                l.visual.SetOffset(Vector3 { X: 0.0, Y: top, Z: 0.0 })?;
                if self.limit() > 0.0 {
                    soft_edges(cx.gfx, l, &self.scroller.cast()?, top, self.area.h * k, self.total * k, 26.0 * k)?;
                }
                kids.InsertAtBottom(&l.visual)?;
            }
        }
        if !self.pins.is_empty() || !self.out.pin_cells.is_empty() && cx.st.pin_drag.is_some() {
            self.moving_pins(cx, w)?;
        }
        match self.out.ring {
            Some((r, q)) => {
                if self.ring.is_none() {
                    let f = Frame::new(cx.gfx, (self.area.w * k, self.total * k), (2.0 * k).round(), cx.st.pal.accent)?;
                    kids.InsertAtTop(&f.visual)?;
                    self.ring = Some(f);
                }
                self.ring.as_ref().unwrap().go(px(r, k), q * k, cx.motion.follow(), Duration::ZERO)?;
            }
            None => {
                if let Some(f) = self.ring.take() {
                    kids.Remove(&f.visual)?;
                }
            }
        }
        match (self.out.caret, &self.caret) {
            (Some(r), Some(c)) => c.place(px(r, k))?,
            (Some(r), None) => {
                let c = Caret::new(cx.gfx, cx.st.pal.accent)?;
                kids.InsertAtTop(&c.visual)?;
                c.place(px(r, k))?;
                self.caret = Some(c);
            }
            (None, _) => {
                if let Some(c) = self.caret.take() {
                    kids.Remove(&c.visual)?;
                }
            }
        }
        Ok(())
    }
    /// Keep in the middle what belongs there. A list that has only just come begins with it.
    fn middle(&mut self, cx: &Cx, w: &What) -> Result<()> {
        let before = std::mem::replace(&mut self.centre, self.out.centre);
        let Some(r) = self.centre.filter(|_| before != self.centre) else { return Ok(()) };
        let to = (r.cy() - self.area.h / 2.0).clamp(0.0, self.limit());
        if to == self.scroll {
            return Ok(());
        }
        self.scroll = to;
        self.paint(cx, w, false)?;
        let spring = cx.motion.follow().filter(|_| before.is_some()).map(|s| Spring::new(s.omega * 0.6, 1.0));
        glide(&self.scroller, 0.0, -(to * cx.scale).round(), spring)?;
        self.mark(cx.scale, spring)
    }
    fn moving_pins(&mut self, cx: &Cx, w: &What) -> Result<()> {
        let kids = self.scroller.Children()?;
        let mut old = std::mem::take(&mut self.pins);
        if let Some(d) = cx.st.pin_drag.as_ref().filter(|d| d.folder.is_some() == matches!(w, What::StartFolder(_))) {
            for (i, tile) in d.tiles.iter().enumerate() {
                if i == d.from {
                    continue;
                }
                let Some(&cell) = self.out.pin_cells.get(d.position(i)) else { continue };
                if cell.bottom() < self.scroll - cell.h || cell.y > self.scroll + self.area.h + cell.h {
                    continue;
                }
                let r = px(cell, cx.scale);
                let group = d.target == Target::Group(i);
                let previous = old.remove(tile);
                let fresh = previous.is_none();
                let (layer, prev, was_group) = match previous {
                    Some(l) => l,
                    None => {
                        let l = cx.gfx.layer()?;
                        kids.InsertAtTop(&l.visual)?;
                        let start = px(self.out.pin_cells.get(i).copied().unwrap_or(cell), cx.scale);
                        glide(&l.visual, start.x, start.y, None)?;
                        l.visual.SetCenterPoint(Vector3 { X: r.w / 2.0, Y: r.h / 2.0, Z: 0.0 })?;
                        (l, start, false)
                    }
                };
                if fresh || was_group != group || layer.stale() || prev.w != r.w || prev.h != r.h {
                    layer.paint(cell.w, cell.h, cx.scale, |p| {
                        let ui = Ui::new(p, cx.st, cx.ctx);
                        views::start::paint_tile(&ui, ui.p.area(), tile, d.preview(i));
                    })?;
                }
                if prev != r {
                    glide(&layer.visual, r.x, r.y, cx.motion.follow())?;
                }
                if group && !was_group {
                    scale(&layer.visual, Some(0.62), 1.0, cx.motion.bounce(), Duration::ZERO)?;
                    fade(&layer.visual, Some(0.45), 1.0, cx.motion.content_in(), Duration::ZERO)?;
                }
                self.pins.insert(tile.clone(), (layer, r, group));
            }
        }
        for (layer, ..) in old.into_values() {
            kids.Remove(&layer.visual)?;
        }
        Ok(())
    }

    /// Scroll no further than it takes to see all of `r`.
    fn show(&mut self, cx: &Cx, w: &What, r: Rect) -> Result<()> {
        let spring = cx.motion.follow().map(|s| Spring::new(s.omega, 1.0));
        // Clear of the edges, where everything fades. At the top the heading above it comes along.
        const EDGE: f32 = 24.0;
        if r.y < 60.0 {
            self.go(cx, w, 0.0, spring)
        } else if r.y - EDGE < self.scroll {
            self.go(cx, w, r.y - EDGE, spring)
        } else if r.bottom() + EDGE > self.scroll + self.area.h {
            self.go(cx, w, r.bottom() + EDGE - self.area.h, spring)
        } else {
            Ok(())
        }
    }
    fn limit(&self) -> f32 {
        (self.total - self.area.h).max(0.0)
    }
    /// Put the mark on the edge where lines end, as far down as the scrolling has got to.
    fn mark(&self, k: f32, spring: Option<Spring>) -> Result<()> {
        let (y, h) = self.marked();
        let w = if self.held { 6.0 } else { 3.0 };
        self.thumb.SetSize(Vector2 { X: (w * k).round(), Y: h * k })?;
        let x = if self.rtl { 1.0 } else { self.area.w - w - 1.0 };
        glide(&self.thumb, (x * k).round(), y * k, spring)
    }
    /// Where the mark is, and how long.
    fn marked(&self) -> (f32, f32) {
        let h = (self.area.h * self.area.h / self.total.max(1.0)).max(24.0);
        ((self.area.h - h) * self.scroll / self.limit().max(1.0), h)
    }
    fn go(&mut self, cx: &Cx, w: &What, to: f32, spring: Option<Spring>) -> Result<()> {
        let to = to.clamp(0.0, self.limit());
        if to == self.scroll {
            return Ok(());
        }
        (self.scroll, self.pushed) = (to, None);
        self.paint(cx, w, false)?;
        glide(&self.scroller, 0.0, -(to * cx.scale).round(), spring)?;
        self.mark(cx.scale, spring)?;
        self.glimpse(cx)
    }
    /// Go on as fast as a finger has pushed it, slower and slower, and no further than there is.
    fn push(&mut self, cx: &Cx, w: &What, speed: f32) -> Result<()> {
        let (was, to) = (self.scroll, (self.scroll + speed * PUSHED).clamp(0.0, self.limit()));
        if (to - was).abs() < 1.0 || cx.motion.reduced {
            return Ok(());
        }
        // With this one it neither jerks when the finger lifts nor runs over the end.
        let spring = Spring::new(speed / (to - was), 1.0);
        (self.scroll, self.pushed) = (to, Some((Instant::now(), was, speed, spring)));
        self.paint(cx, w, false)?;
        push(&self.scroller, -(to * cx.scale).round(), -speed * cx.scale, spring)?;
        self.mark(cx.scale, Some(spring))?;
        self.glimpse(cx)
    }
    /// A finger has come down on it. If it is still on its way, it stays where it is.
    fn stop(&mut self, cx: &Cx, w: &What) -> Result<bool> {
        let Some((since, from, speed, spring)) = self.pushed else { return Ok(false) };
        let at = spring.sample(from, speed, self.scroll, since.elapsed().as_secs_f32()).0;
        let far = (at - self.scroll).abs() > 2.0;
        if far {
            self.go(cx, w, at, None)?;
        }
        self.pushed = None;
        Ok(far)
    }
    /// Show for a moment where we are.
    fn glimpse(&self, cx: &Cx) -> Result<()> {
        if self.held {
            return Ok(());
        }
        let a = cx.gfx.compositor.CreateScalarKeyFrameAnimation()?;
        for (t, v) in [(0.1, 1.0), (0.6, 1.0), (1.0, 0.0)] {
            a.InsertKeyFrame(t, v)?;
        }
        a.SetDuration(smooth_compose::glass::span(Duration::from_millis(900)))?;
        self.thumb.StartAnimation(h!("Opacity"), &a)
    }
    /// Begin where the page before this one had got to.
    fn resume(&mut self, cx: &Cx, w: &What, at: f32) -> Result<()> {
        self.scroll = at.clamp(0.0, self.limit());
        self.paint(cx, w, false)?;
        glide(&self.scroller, 0.0, -(self.scroll * cx.scale).round(), None)?;
        self.mark(cx.scale, None)
    }
}

/// A sprite on screen. A picture has two parts: the outer one glides to its place and grows under
/// the pointer, the picture inside gives way and hops.
struct Live {
    sprite: Sprite,
    pic: Option<(ContainerVisual, Layer)>,
    dot: Option<Frame>,
    /// On the picture, and a part of it, so it grows and hops along. Painted apart, for it reaches over the edge.
    badge: Option<Layer>,
}
impl Live {
    fn wear(&mut self, cx: &Cx, s: &Sprite) -> Result<()> {
        let Some((_, l)) = &self.pic else { return Ok(()) };
        let Some(b) = &s.badge else {
            return self.badge.take().map_or(Ok(()), |old| l.visual.Children()?.Remove(&old.visual));
        };
        let new = self.badge.is_none();
        if new {
            let v = cx.gfx.layer()?;
            l.visual.Children()?.InsertAtTop(&v.visual)?;
            self.badge = Some(v);
        }
        let Some(v) = &self.badge else { return Ok(()) };
        if new || self.sprite.badge != s.badge || self.sprite.r.w != s.r.w || v.stale() {
            let (k, at) = (cx.scale, b.place(s.r));
            v.paint(at.w, at.h, k * 2.0, |p| b.draw(p, p.area()))?;
            v.stretch()?;
            v.visual.SetSize(Vector2 { X: at.w * k, Y: at.h * k })?;
            v.visual.SetOffset(Vector3 { X: ((at.x - s.r.x) * k).round(), Y: ((at.y - s.r.y) * k).round(), Z: 0.0 })?;
        }
        Ok(())
    }
}

/// What a finger does to a list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pull {
    /// It has come down.
    Stop,
    By(f32),
    /// Lifted while it was moving this fast.
    Push(f32),
}

/// What can happen to a picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Poke {
    Down,
    Up,
    /// So many units high.
    Hop(f32),
    Dip,
}
/// How far a hop goes when something opens, and when it only comes to the front.
pub const LEAP: f32 = 15.0;
pub const STEP: f32 = 6.0;

/// A button of an island that is a tab while that is a panel: what it shows and its name lie below each other on a
/// strip, of which the shape of its highlight shows one.
struct Tab {
    strip: ContainerVisual,
    name: Layer,
    open: bool,
    /// Under both, for as long as it is the selected one or pointed at.
    light: SpriteVisual,
    on: bool,
    pointed: bool,
    /// How the two are held in the middle: see `Tabs::center`.
    mid: [Option<(f32, f32)>; 2],
}
impl Tab {
    /// There is one light for both, so they never lie over each other.
    fn shine(&mut self, m: Motion, on: bool, pointed: bool) -> Result<()> {
        let (was, chosen) = (self.on || self.pointed, on != self.on);
        (self.on, self.pointed) = (on, pointed);
        match on || pointed {
            now if now == was => Ok(()),
            // It is to be seen going while the tab shrinks.
            false if chosen => dim(&self.light, 0.0, m.switch().time()),
            now => fade(&self.light, None, now as u8 as f32, m.content_in().mul_f32(if chosen { 2.0 } else { 0.6 }), Duration::ZERO),
        }
    }
}
/// An icon that moves, at its place.
struct Playful {
    layer: Layer,
    at: Rect,
    it: Playing,
}
impl Playful {
    fn paint(&self) -> Result<()> {
        let Some(b) = &self.it.picture else { return Ok(()) };
        let r = rect(0.0, 0.0, b.w as f32, b.h as f32);
        self.layer.paint(r.w, r.h, 1.0, |p| p.image(b, r, 0.0, 1.0))
    }
}
/// The next tab follows so much later, beginning with the selected one.
const STAGGER: Duration = Duration::from_millis(25);

/// One content of the glass. Another panel is a new page fading in; another list under the
/// same chrome keeps this page and cross-fades only the list.
pub struct Page {
    root: ContainerVisual,
    above: ContainerVisual,
    /// The pictures that a lens magnifies, and the dots under them. Both are in `above`.
    pics: ContainerVisual,
    dots: ContainerVisual,
    slide: Slide,
    /// What it paints, if not the whole view.
    part: Option<Still>,
    /// Where the buttons of the island are, if this is a panel that has them.
    row: Option<Rect>,
    /// What stays may be smaller than the page: where it begins there.
    at: (f32, f32),
    /// How far from the end of the glass it is tied to that, and its size then, in physical pixels.
    tied: Option<(f32, f32, f32)>,
    /// The buttons among what stays are tabs, and this is one of them.
    tabs: Option<Tabs>,
    tab: Option<Tab>,
    /// What stays when another page of the same panel takes the place of this one, which then gets it.
    still: Vec<Page>,
    /// Stands in for all of it on the way out.
    picture: Option<ContainerVisual>,
    chrome: Layer,
    /// Under the chrome: see `Out::hollow`.
    hollow: Option<Layer>,
    size: Rect,
    body: Option<Body>,
    /// The list of the day, which scrolls apart from the other one.
    day: Option<Body>,
    hover: Option<Frame>,
    ring: Option<Frame>,
    focus: Option<Frame>,
    caret: Option<Caret>,
    wave: Option<(Rect, Color, Wave)>,
    run: Option<(Rect, Color, Run)>,
    marquee: Option<(Rect, String, Marquee)>,
    verse: Option<(Rect, String, Verse)>,
    sprites: HashMap<String, Live>,
    /// On their way out: from where to take them, and when.
    gone: Vec<(ContainerVisual, Visual, Instant)>,
    scenes: Vec<Playful>,
    turned: bool,
    /// Follows the pointer, so it is not told where to be.
    pub held: Option<String>,
    pub out: Out,
}

/// Live window pictures are drawn above our visuals, so a gliding ring would pass behind them.
fn ring_spring(follow: Option<Spring>, has_thumbs: bool) -> Option<Spring> {
    follow.filter(|_| !has_thumbs)
}

impl Page {
    fn new(cx: &Cx, glass: &Glass) -> Result<Page> {
        let c = &cx.gfx.compositor;
        let (root, above) = (c.CreateContainerVisual()?, c.CreateContainerVisual()?);
        let chrome = cx.gfx.layer()?;
        root.Children()?.InsertAtTop(&chrome.visual)?;
        glass.content.Children()?.InsertAtTop(&root)?;
        glass.above.Children()?.InsertAtTop(&above)?;
        let (pics, dots) = (c.CreateContainerVisual()?, c.CreateContainerVisual()?);
        above.Children()?.InsertAtTop(&dots)?;
        above.Children()?.InsertAtTop(&pics)?;
        if cx.st.cfg.bar.magnify && !cx.motion.reduced {
            cx.lens.shift(&pics.cast()?, views::bar::growth(cx.st, cx.scale).shift)?;
        }
        Ok(Page {
            root,
            above,
            pics,
            dots,
            slide: Slide::new(cx.gfx)?,
            part: None,
            row: None,
            at: (0.0, 0.0),
            tied: None,
            tabs: None,
            tab: None,
            still: vec![],
            picture: None,
            chrome,
            hollow: None,
            size: Rect::default(),
            body: None,
            day: None,
            hover: None,
            ring: None,
            focus: None,
            caret: None,
            wave: None,
            run: None,
            marquee: None,
            verse: None,
            sprites: HashMap::new(),
            gone: vec![],
            scenes: vec![],
            turned: false,
            held: None,
            out: Out::default(),
        })
    }

    fn drop_part(&self, v: &impl Interface) {
        if let Ok(v) = v.cast::<Visual>() {
            let _ = v.Parent().and_then(|p| p.Children()).and_then(|c| c.Remove(&v));
        }
    }

    /// The scrolled part a place is in.
    fn part(&self, p: Place) -> Option<&Body> {
        match p {
            Place::Chrome(_) => None,
            Place::Body(_) => self.body.as_ref(),
            Place::Day(_) => self.day.as_ref(),
        }
    }
    /// Put a scrolled part where the chrome has left room for it. It stays where it was scrolled to,
    /// unless it shows something else now.
    fn lay(&mut self, cx: &Cx, w: &What, was: Option<Body>, room: Option<(Rect, f32)>, day: Option<Date>, swap: bool) -> Result<Option<Body>> {
        let Some((area, total)) = room else {
            match was {
                Some(b) if swap => self.retire(cx, b)?,
                Some(b) => self.drop_part(&b.clip),
                None => {}
            }
            return Ok(None);
        };
        let mut b = match was {
            Some(b) if !swap && b.area == area && b.total == total && b.day == day => b,
            was => {
                let mut b = Body::new(cx, &self.root, area, total, day)?;
                if swap {
                    b.scroll = 0.0;
                    fade(&b.clip, Some(0.0), 1.0, cx.motion.content_in(), Duration::ZERO)?;
                    if let Some(old) = was {
                        self.retire(cx, old)?;
                    }
                } else if let Some(old) = was {
                    self.drop_part(&old.clip);
                    b.scroll = if old.day == day { old.scroll.clamp(0.0, b.limit()) } else { 0.0 };
                    glide(&b.scroller, 0.0, -(b.scroll * cx.scale).round(), None)?;
                }
                // It must be in its place before it is seen for the first time.
                b.mark(cx.scale, None)?;
                b
            }
        };
        b.paint(cx, w, true)?;
        b.middle(cx, w)?;
        Ok(Some(b))
    }

    /// The list that was there fades out under the new one, then goes.
    fn retire(&mut self, cx: &Cx, old: Body) -> Result<()> {
        let out = cx.motion.content_out();
        fade(&old.clip, None, 0.0, out, Duration::ZERO)?;
        self.gone.push((self.root.clone(), old.clip.cast()?, Instant::now() + out));
        Ok(())
    }

    fn resize(&mut self, p: Rect) -> bool {
        if (p.w, p.h) == (self.size.w, self.size.h) {
            return false;
        }
        self.size = p;
        // These are as large as the page.
        for f in [self.hover.take(), self.ring.take(), self.focus.take()].into_iter().flatten() {
            self.drop_part(&f.visual);
        }
        true
    }
    /// `at`: the glass' target in units of the interface. `swap`: another list under the same
    /// chrome, so the list cross-fades and starts at its top, however alike the two lists are.
    fn paint(&mut self, cx: &Cx, glass: &Glass, w: &What, at: Rect, swap: bool) -> Result<()> {
        let k = cx.scale;
        let p = px(at, k);
        if self.resize(p) {
            glass.pin(&self.root, p.w, p.h, &self.slide)?;
            glass.pin(&self.above, p.w, p.h, &self.slide)?;
        }
        // An island a little different: the new picture is there before the old one goes, so what is in both does not move.
        let soft = swap && matches!(w, What::Island(_)) && !cx.motion.content_in().is_zero();
        if soft {
            let new = cx.gfx.layer()?;
            self.root.Children()?.InsertAbove(&new.visual, &self.chrome.visual)?;
            let old = std::mem::replace(&mut self.chrome, new);
            fade(&self.chrome.visual, Some(0.0), 1.0, cx.motion.content_in(), Duration::ZERO)?;
            self.part_out(cx, old.visual.cast()?, true)?;
            // They are on the old one, and go with it.
            self.scenes.clear();
        }
        let mut out = Out::default();
        self.chrome.paint(at.w, at.h, k, |p| {
            let mut ui = Ui::new(p, cx.st, cx.ctx);
            match self.part {
                Some(part) => views::draw_still(&mut ui, part),
                None => {
                    if let Some(r) = self.row {
                        ui.p.room = if r.y > 0.0 { rect(0.0, 0.0, at.w, r.y) } else { rect(0.0, r.h, at.w, at.h - r.h) };
                    }
                    views::draw(&mut ui, w)
                }
            }
            out = ui.done();
        })?;
        self.out = out;
        self.hollow(cx, glass)?;
        self.parts(cx, soft)?;
        self.sprites(cx)?;
        self.stay(cx, glass, w, at)?;
        let (body, day) = (self.body.take(), self.day.take());
        self.body = self.lay(cx, w, body, self.out.body, None, swap)?;
        self.day = self.lay(cx, w, day, self.out.day, Some(cx.st.day), false)?;
        if swap {
            // Places have new numbers: no frame may stay on the place it had.
            self.hover(cx, None)?;
            self.focus(cx, w, None)?;
        }
        Ok(())
    }

    /// Paint what stays. It is a page of its own, whose places and fields count as those of this one.
    fn stay(&mut self, cx: &Cx, glass: &Glass, w: &What, at: Rect) -> Result<()> {
        if self.part.is_some() {
            return Ok(());
        }
        let parts = views::still(cx.st, &cx.gfx.shared, cx.ctx, w, self.row.is_some());
        for s in self.still.drain(parts.len().min(self.still.len())..) {
            s.remove(glass);
        }
        let strip = self.row.unwrap_or(rect(0.0, 0.0, at.w, at.h));
        let places = if matches!(parts[..], [Still::Button(_), ..]) { self.tabs(cx, glass, w, at.w)? } else { vec![] };
        for (i, part) in parts.iter().enumerate() {
            if self.still.len() == i {
                self.still.push(Page { part: Some(*part), ..Page::new(cx, glass)? });
            }
            let s = &mut self.still[i];
            let place = match part {
                Still::Keys => views::bar::keys_at(cx.st, cx.ctx, at.w, at.h),
                _ => places.get(i).map_or(strip, |p| p.1),
            };
            s.at = (place.x, strip.y);
            match (&self.tabs, places.get(i)) {
                (Some(t), Some(b)) => s.tab(cx, glass, t, &b.0, place.w, self.row.is_some())?,
                _ => s.paint(cx, glass, w, rect(0.0, 0.0, place.w, place.h), false)?,
            }
            if *part == Still::Keys {
                // The island changes its size with what is beside them, and they keep to its end.
                let to = ((at.w - place.x) * cx.scale).round();
                if s.tied.replace((to, s.size.w, s.size.h)) != Some((to, s.size.w, s.size.h)) {
                    let ay = glass.anchor().1;
                    for v in [&s.root, &s.above] {
                        glass.hold(v, (1.0, ay), (-to, -s.size.h * ay), Some(&s.slide))?;
                    }
                }
            }
            self.out.spots.extend(s.out.spots.iter().cloned().map(|b| Spot { r: b.r.offset(place.x, strip.y), ..b }));
            self.out.edits.extend(s.out.edits.iter().cloned());
            self.out.caret = self.out.caret.or(s.out.caret);
        }
        Ok(())
    }
    /// Send the edges of the tabs where they belong, and say where that is. The glass is `wide`.
    fn tabs(&mut self, cx: &Cx, glass: &Glass, w: &What, wide: f32) -> Result<Vec<(views::bar::Part, Rect)>> {
        let (k, sh) = (cx.scale, &cx.gfx.shared);
        let open = self.row.is_some();
        let all = views::bar::buttons(cx.st, sh, cx.ctx, open.then_some(w));
        // Everything begins and ends on a whole pixel.
        let (edge, wide) = ((views::bar::EDGE * k).round(), (wide * k).round());
        let mut x = 0.0;
        let ends: Vec<f32> = (1..=all.len())
            .map(|i| {
                x += (all[i - 1].named * k).ceil();
                match all.get(i) {
                    _ if open => x,
                    Some(b) => (b.x * k).round() - edge,
                    None => wide - edge * 2.0,
                }
            })
            .collect();
        let mut how = cx.motion.switch();
        if self.tabs.as_ref().is_none_or(|t| t.len() != all.len()) {
            for s in self.still.drain(..) {
                s.remove(glass);
            }
            self.tabs = Some(Tabs::new(cx.gfx, glass, all.len(), (views::bar::H * k).round(), edge)?);
            how = Path::Jump;
        }
        let t = self.tabs.as_mut().unwrap();
        t.go(glass, &ends, all.iter().position(|b| b.on).unwrap_or(t.at), how)?;
        let room = wide - edge * 2.0 - ends.last().unwrap_or(&0.0);
        let x = |i: usize| edge + if i == 0 { 0.0 } else { ends[i - 1] } + if i > t.at { room } else { 0.0 };
        Ok(all.into_iter().enumerate().map(|(i, b)| (b, rect(x(i) / k, 0.0, (x(i + 1) - x(i)) / k, views::bar::H))).collect())
    }
    /// Paint both faces of a tab, what it shows in the island and its name, and have the right one in sight.
    /// The name comes from below and pushes the other out at the top. When the panel closes, it goes back down.
    fn tab(&mut self, cx: &Cx, glass: &Glass, t: &Tabs, b: &views::bar::Part, wide: f32, open: bool) -> Result<()> {
        let k = cx.scale;
        let high = views::bar::H;
        let Some(Still::Button(i)) = self.part else { return Ok(()) };
        self.resize(px(rect(0.0, 0.0, wide, high), k));
        let far = ((high - views::bar::EDGE * 2.0) * k).round();
        let fresh = self.tab.is_none();
        if fresh {
            let (strip, name) = (cx.gfx.compositor.CreateContainerVisual()?, cx.gfx.layer()?);
            self.drop_part(&self.chrome.visual);
            strip.Children()?.InsertAtTop(&self.chrome.visual)?;
            strip.Children()?.InsertAtTop(&name.visual)?;
            below(&name.visual, far)?;
            self.root.Children()?.InsertAtBottom(&strip)?;
            self.slide.carries(&strip)?;
            t.hold(glass, &self.root, i, true)?;
            t.hold(glass, &self.above, i, false)?;
            let light = t.light(glass, &self.root, i, cx.st.pal.glow)?;
            self.tab = Some(Tab { strip, name, open, light, on: false, pointed: false, mid: [None; 2] });
        }
        let mut out = Out::default();
        self.chrome.paint(b.w, high, k, |p| {
            let mut ui = Ui::new(p, cx.st, cx.ctx);
            views::draw_still(&mut ui, Still::Button(i));
            out = ui.out;
        })?;
        // All of the tab can be clicked.
        out.spots.iter_mut().for_each(|s| s.r = rect(0.0, s.r.y, wide, s.r.h));
        self.out = out;
        self.scenes(cx)?;
        let f = self.tab.as_mut().unwrap();
        f.name.paint(b.named, high, k, |p| {
            let a = p.area();
            Ui::new(p, cx.st, cx.ctx).center(&b.name, a, 13.0, 600, cx.st.pal.text)
        })?;
        // Each is exactly in the middle when it is the one to be seen.
        for (n, (v, own, seen)) in [(&self.chrome.visual, b.w, !open), (&f.name.visual, b.named, open)].into_iter().enumerate() {
            if !seen && !fresh {
                continue;
            }
            let room = if seen { self.size.w } else { (own * k).ceil() };
            let at = (room, ((room - v.Size()?.X) / 2.0).round());
            if f.mid[n].replace(at) != Some(at) {
                t.center(glass, v, i, at.0, at.1)?;
            }
        }
        f.shine(cx.motion, b.on, f.pointed)?;
        if fresh || f.open != open {
            f.open = open;
            let (how, after) = if fresh { (Path::Jump, Duration::ZERO) } else { (cx.motion.switch(), STAGGER * i.abs_diff(t.at) as u32) };
            self.slide.go(Instant::now(), (0.0, if open { -far } else { 0.0 }), how, after)?;
        }
        Ok(())
    }
    /// What it paints on that is not above everything.
    fn face(&self) -> Result<Visual> {
        match &self.tab {
            Some(t) => t.strip.cast(),
            None => self.chrome.visual.cast(),
        }
    }
    /// Which of the things that stay a place is in, and its number there.
    fn in_still(&self, p: Place) -> Option<(usize, Place)> {
        let Place::Chrome(i) = p else { return None };
        // Their places come after those of the page.
        let mut from = self.out.spots.len() - self.still.iter().map(|s| s.out.spots.len()).sum::<usize>();
        self.still.iter().enumerate().find_map(|(n, s)| {
            let at = i.checked_sub(from).filter(|at| *at < s.out.spots.len());
            from += s.out.spots.len();
            Some((n, Place::Chrome(at?)))
        })
    }

    /// A shade of its own colour would lie in a small island like a block, so the field goes while the glass shrinks.
    fn hollow(&mut self, cx: &Cx, glass: &Glass) -> Result<()> {
        let Some((r, q)) = self.out.hollow else {
            if let Some(l) = self.hollow.take() {
                self.drop_part(&l.visual);
            }
            return Ok(());
        };
        if self.hollow.is_none() {
            let l = cx.gfx.layer()?;
            self.root.Children()?.InsertAtBottom(&l.visual)?;
            self.hollow = Some(l);
        }
        let (l, at) = (self.hollow.as_ref().unwrap(), px(r, cx.scale));
        l.paint(r.w, r.h, cx.scale, |p| sunk(p, &cx.st.pal, p.area(), q))?;
        l.visual.SetOffset(Vector3 { X: at.x, Y: at.y, Z: 0.0 })?;
        let (from, to) = (at.h * 3.0, at.h * 7.0);
        if self.part.is_some() {
            // There is nothing but the field on this page, so its text goes too.
            glass.show_from(&self.chrome.visual, from, to)?;
        }
        glass.show_from(&l.visual, from, to)
    }

    /// Match the icons that move with the ones the view declared.
    fn scenes(&mut self, cx: &Cx) -> Result<()> {
        let mut old = std::mem::take(&mut self.scenes);
        for (s, show) in self.out.scenes.iter().zip(cx.st.show.iter().cycle()) {
            let r = px(s.r, cx.scale);
            let size = (r.w as u32, r.h as u32);
            let role = if cx.motion.reduced { s.role.still() } else { s.role.clone() };
            // Its place first: two hours may have the same weather.
            let same = |p: &Playful| p.it.is(show, &role, size);
            let i = old.iter().position(|p| same(p) && p.at == r).or_else(|| old.iter().position(same));
            let mut p = match i {
                Some(i) => old.swap_remove(i),
                None => {
                    let p = Playful { layer: cx.gfx.layer()?, at: Rect::default(), it: Playing::new(show, role, size) };
                    p.paint()?;
                    // It belongs to what is painted, and goes where that goes.
                    self.chrome.visual.Children()?.InsertAtTop(&p.layer.visual)?;
                    p
                }
            };
            if p.layer.stale() {
                p.paint()?;
            }
            if p.at != r {
                p.at = r;
                p.layer.visual.SetOffset(Vector3 { X: r.x, Y: r.y, Z: 0.0 })?;
            }
            self.scenes.push(p);
        }
        for p in old {
            self.drop_part(&p.layer.visual);
        }
        Ok(())
    }

    /// Take a part away. `soft`: while another one comes in its place.
    fn part_out(&mut self, cx: &Cx, v: Visual, soft: bool) -> Result<()> {
        if !soft {
            self.drop_part(&v);
            return Ok(());
        }
        let time = cx.motion.content_in();
        fade(&v, None, 0.0, time, time.mul_f32(0.5))?;
        self.gone.push((self.root.clone(), v, Instant::now() + time.mul_f32(1.5)));
        Ok(())
    }

    fn parts(&mut self, cx: &Cx, soft: bool) -> Result<()> {
        self.scenes(cx)?;
        let (k, pal, kids) = (cx.scale, &cx.st.pal, self.root.Children()?);
        let area = (self.size.w, self.size.h);
        match self.out.ring {
            Some((r, q)) => {
                if self.ring.is_none() {
                    let f = Frame::new(cx.gfx, area, (2.0 * k).round(), pal.accent)?;
                    kids.InsertAtTop(&f.visual)?;
                    self.ring = Some(f);
                }
                let spring = ring_spring(cx.motion.follow(), !self.out.thumbs.is_empty());
                self.ring.as_ref().unwrap().go(px(r, k), q * k, spring, Duration::ZERO)?;
            }
            None => {
                if let Some(f) = self.ring.take() {
                    self.drop_part(&f.visual);
                }
            }
        }
        match self.out.wave {
            Some((r, c)) => {
                let r = px(r, k);
                match &mut self.wave {
                    Some((at, col, w)) if *at == r => {
                        if *col != c {
                            *col = c;
                            w.color(cx.gfx, c)?;
                        }
                    }
                    _ => {
                        if let Some(w) = self.wave.take() {
                            self.part_out(cx, w.2.visual.cast()?, soft)?;
                        }
                        let w = Wave::new(cx.gfx, r, c)?;
                        if soft {
                            fade(&w.visual, Some(0.0), 1.0, cx.motion.content_in(), Duration::ZERO)?;
                        }
                        kids.InsertAtTop(&w.visual)?;
                        self.wave = Some((r, c, w));
                    }
                }
            }
            None => {
                if let Some(w) = self.wave.take() {
                    self.part_out(cx, w.2.visual.cast()?, soft)?;
                }
            }
        }
        let run = self.out.run.map(|(r, c, done)| (px(r, k), c, done));
        if self.run.as_ref().map(|w| (w.0, w.1)) != run.map(|w| (w.0, w.1)) {
            let had = self.run.take();
            // Where the island has only become wider it is the same line.
            let soft = soft && (had.is_none() || run.is_none());
            if let Some(w) = had {
                self.part_out(cx, w.2.visual.cast()?, soft)?;
            }
            if let Some((r, c, done)) = run {
                let w = Run::new(cx.gfx, r, c, done)?;
                if soft {
                    fade(&w.visual, Some(0.0), 1.0, cx.motion.content_in(), Duration::ZERO)?;
                }
                kids.InsertAtTop(&w.visual)?;
                self.run = Some((r, c, w));
            }
        }
        match self.out.marquee.clone() {
            Some((r, t, s)) => {
                let r = px(r, k);
                if self.marquee.as_ref().is_none_or(|m| m.0 != r || m.1 != t) {
                    if let Some(m) = self.marquee.take() {
                        self.part_out(cx, m.2.visual.cast()?, soft)?;
                    }
                    let m = Marquee::new(cx.gfx, r, k, &t, s, reads_rtl(&t))?;
                    if soft {
                        fade(&m.visual, Some(0.0), 1.0, cx.motion.content_in(), Duration::ZERO)?;
                    }
                    kids.InsertAtTop(&m.visual)?;
                    self.marquee = Some((r, t, m));
                }
            }
            None => {
                if let Some(m) = self.marquee.take() {
                    self.part_out(cx, m.2.visual.cast()?, soft)?;
                }
            }
        }
        match self.out.verse.clone() {
            Some((r, t, s)) => {
                let r = px(r, k);
                if self.verse.as_ref().is_none_or(|v| v.0 != r) {
                    if let Some(v) = self.verse.take() {
                        self.part_out(cx, v.2.visual.cast()?, soft)?;
                    }
                    let v = Verse::new(cx.gfx, r)?;
                    if soft {
                        fade(&v.visual, Some(0.0), 1.0, cx.motion.content_in(), Duration::ZERO)?;
                    }
                    kids.InsertAtTop(&v.visual)?;
                    self.verse = Some((r, String::new(), v));
                }
                // Another theme writes the same words anew.
                let now = format!("{t}\n{:?}", s.color);
                if let Some(v) = self.verse.as_mut().filter(|v| v.1 != now) {
                    let (on, time) = cx.motion.verse();
                    v.2.show(cx.gfx, k, &t, s, cx.st.rtl, on, time)?;
                    v.1 = now;
                }
            }
            None => {
                if let Some(v) = self.verse.take() {
                    self.part_out(cx, v.2.visual.cast()?, soft)?;
                }
            }
        }
        match self.out.caret {
            Some(r) => {
                if self.caret.is_none() {
                    let c = Caret::new(cx.gfx, pal.accent)?;
                    // It belongs to the text, and goes when that goes.
                    self.chrome.visual.Children()?.InsertAtTop(&c.visual)?;
                    self.caret = Some(c);
                }
                self.caret.as_ref().unwrap().place(px(r, k))?;
            }
            None => {
                if let Some(c) = self.caret.take() {
                    self.drop_part(&c.visual);
                }
            }
        }
        Ok(())
    }

    /// Match the sprites on screen with the ones the view declared: move, change, add, remove.
    fn sprites(&mut self, cx: &Cx) -> Result<()> {
        let k = cx.scale;
        let (pics, dots) = (self.pics.Children()?, self.dots.Children()?);
        let edge = cx.st.cfg.bar.edge;
        let (long, deep) = edge.turn((self.size.w, self.size.h));
        let list = std::mem::take(&mut self.out.sprites);
        let first = self.sprites.is_empty();
        let mut old = std::mem::take(&mut self.sprites);
        for s in &list {
            let r = px(s.r, k);
            let was = old.remove(&s.key);
            let fresh = was.is_none();
            let mut live = was.unwrap_or(Live { sprite: s.clone(), pic: None, dot: None, badge: None });
            let q = r.h / 2.0;
            match &s.draw {
                Drawn::Dot(col) => {
                    if live.dot.is_none() {
                        let f = Frame::new(cx.gfx, edge.turn((long * 4.0, deep * 2.0)), 0.0, *col)?;
                        dots.InsertAtBottom(&f.visual)?;
                        live.dot = Some(f);
                    }
                    let d = live.dot.as_ref().unwrap();
                    if live.sprite.draw != s.draw {
                        d.color(cx.gfx, *col)?;
                    }
                    d.go(r, q, cx.motion.follow(), cx.motion.content_in())?;
                }
                _ => {
                    let changed = live.sprite.draw != s.draw || live.sprite.r.w != s.r.w || live.sprite.r.h != s.r.h;
                    if live.pic.is_none() {
                        let (holder, l) = (cx.gfx.compositor.CreateContainerVisual()?, cx.gfx.layer()?);
                        holder.Children()?.InsertAtTop(&l.visual)?;
                        pics.InsertAtTop(&holder)?;
                        live.pic = Some((holder, l));
                    }
                    let (holder, l) = live.pic.as_ref().unwrap();
                    if fresh || changed || l.stale() {
                        // Twice the pixels where the picture may grow.
                        let more = if s.magnify { 2.0 } else { 1.0 };
                        l.paint(s.r.w, s.r.h, k * more, |p| {
                            let a = p.area();
                            draw_sprite(p, &cx.st.pal, &s.draw, a)
                        })?;
                        l.stretch()?;
                        l.visual.SetSize(Vector2 { X: r.w, Y: r.h })?;
                        holder.SetSize(Vector2 { X: r.w, Y: r.h })?;
                    }
                    if fresh || changed {
                        // It stands on the edge of the screen; the mark turns around its middle. One can take the place of the other.
                        let ground = if s.draw.turns() { (0.5, 0.5) } else { edge.anchor() };
                        l.visual.SetCenterPoint(Vector3 { X: r.w * ground.0, Y: r.h * ground.1, Z: 0.0 })?;
                        // A picture that came while Start is open does not lie on its side.
                        let angle = if s.draw.turns() && self.turned { 90.0 } else { 0.0 };
                        put(&l.visual, h!("RotationAngleInDegrees"), angle)?;
                    }
                    if fresh && s.magnify {
                        holder.SetCenterPoint(Vector3 { X: r.w / 2.0, Y: r.h / 2.0, Z: 0.0 })?;
                        if cx.st.cfg.bar.magnify && !cx.motion.reduced {
                            cx.lens.attach(&holder.cast()?, views::bar::growth(cx.st, k), edge.upright())?;
                        }
                    }
                    if self.held.as_deref() != Some(&s.key) {
                        glide(holder, r.x, r.y, cx.motion.follow().filter(|_| !fresh))?;
                    }
                    if fresh && !first {
                        fade(holder, Some(0.0), 1.0, cx.motion.content_in(), Duration::ZERO)?;
                        if !matches!(s.draw, Drawn::Label(..)) {
                            scale(&l.visual, Some(0.35), 1.0, cx.motion.bounce(), Duration::ZERO)?;
                        }
                    }
                }
            }
            live.wear(cx, s)?;
            live.sprite = s.clone();
            self.sprites.insert(s.key.clone(), live);
        }
        let out = cx.motion.popover();
        for (_, l) in old {
            let is_label = matches!(l.sprite.draw, Drawn::Label(..));
            let (host, v): (_, Visual) = match (&l.pic, &l.dot) {
                (Some((holder, l)), _) => {
                    if !is_label {
                        zoom(&l.visual, None, 0.4, out)?;
                    }
                    (&self.pics, holder.cast()?)
                }
                (_, Some(d)) => (&self.dots, d.visual.cast()?),
                _ => continue,
            };
            fade(&v, None, 0.0, out, Duration::ZERO)?;
            self.gone.push((host.clone(), v, Instant::now() + out));
        }
        self.out.sprites = list;
        // New ones came in on top.
        self.raise_held()
    }
    fn raise_held(&self) -> Result<()> {
        if let Some((holder, _)) = self.held.as_ref().and_then(|k| self.sprites.get(k)?.pic.as_ref()) {
            let kids = self.pics.Children()?;
            kids.Remove(holder)?;
            kids.InsertAtTop(holder)?;
        }
        Ok(())
    }
    /// Hold a sprite under the pointer, in front of the others. `at`: where along the bar its middle is.
    pub fn carry(&mut self, edge: Edge, key: &str, at: f32, k: f32) -> Result<()> {
        if self.held.as_deref() != Some(key) {
            self.held = Some(key.into());
            self.raise_held()?;
        }
        if let Some((l, s)) = self.sprites.get(key).and_then(|l| Some((l.pic.as_ref()?, &l.sprite))) {
            let r = edge.slide(s.r, at - edge.turn((s.r.w, s.r.h)).0 / 2.0);
            glide(&l.0, (r.x * k).round(), (r.y * k).round(), None)?;
        }
        Ok(())
    }

    /// Let a picture feel what happened to it.
    pub fn poke(&self, cx: &Cx, key: &str, p: Poke) -> Result<()> {
        let Some((_, l)) = self.sprites.get(key).and_then(|l| l.pic.as_ref()) else { return Ok(()) };
        let up = |by: f32| cx.st.cfg.bar.edge.inward(by * cx.scale);
        let v: Visual = l.visual.cast()?;
        match p {
            _ if cx.motion.reduced => Ok(()),
            Poke::Down => scale(&v, None, 0.8, cx.motion.feedback(), Duration::ZERO),
            Poke::Up => scale(&v, None, 1.0, cx.motion.bounce(), Duration::ZERO),
            Poke::Hop(_) if cx.motion.hop().is_zero() => scale(&v, None, 1.0, cx.motion.bounce(), Duration::ZERO),
            // A smaller hop takes less time.
            Poke::Hop(high) => play::hop(&v, up(high), cx.motion.hop().mul_f32((high / LEAP).sqrt().min(1.0))),
            Poke::Dip => play::dip(&v, up(-7.0), cx.motion.bounce()),
        }
    }
    /// Put the pictures and dots where they belong, for the reason `Glass::settle` gives. `k`: the scale of the screen.
    pub fn settle(&self, k: f32) -> Result<()> {
        for (key, l) in &self.sprites {
            if let Some(d) = &l.dot {
                d.settle()?;
            }
            let Some((holder, p)) = &l.pic else { continue };
            if self.held.as_ref() != Some(key) {
                let r = px(l.sprite.r, k);
                glide(holder, r.x, r.y, None)?;
            }
            glide(&p.visual, 0.0, 0.0, None)?;
            scale(&p.visual, None, 1.0, None, Duration::ZERO)?;
        }
        Ok(())
    }
    /// The mark lies on its side while Start is open.
    pub fn turn(&mut self, cx: &Cx, on: bool) -> Result<()> {
        if std::mem::replace(&mut self.turned, on) == on {
            return Ok(());
        }
        match self.sprites.values().find(|l| l.sprite.draw.turns()).and_then(|l| l.pic.as_ref()) {
            Some((_, l)) => go(&l.visual, h!("RotationAngleInDegrees"), None, if on { 90.0 } else { 0.0 }, cx.motion.panel(), Duration::ZERO),
            None => Ok(()),
        }
    }

    /// A place gives way under the finger and lights up from there; `None` when it is let go.
    pub fn press(&mut self, cx: &Cx, p: Place, at: Option<(f32, f32)>) -> Result<()> {
        if let Some((n, p)) = self.in_still(p) {
            let s = &mut self.still[n];
            let (x, y) = s.at;
            return s.press(cx, p, at.map(|a| (a.0 - x, a.1 - y)));
        }
        let k = cx.scale;
        let frame = match p {
            Place::Chrome(_) => self.hover.as_ref(),
            _ => self.part(p).map(|b| &b.hover),
        };
        if let Some(f) = frame {
            let (by, on) = if at.is_some() { (2.0 * k, cx.motion.feedback()) } else { (0.0, cx.motion.bounce()) };
            f.squeeze(by, on)?;
        }
        let time = cx.motion.bloom();
        let Some(((x, y), (r, q))) = at.zip(self.spot(p).and_then(|s| Some((s.r, s.glow?)))).filter(|_| !time.is_zero()) else { return Ok(()) };
        let c = cx.st.pal.glow;
        let light = c.alpha((c.a * 3.2).min(0.5));
        // Above what is painted, below what moves.
        let (host, above, x, y): (_, Visual, _, _) = match self.part(p) {
            Some(b) => (b.scroller.clone(), b.hover.visual.cast()?, x - b.area.x, y - b.area.y + b.scroll),
            _ => (self.root.clone(), self.face()?, x, y),
        };
        let v = play::bloom(cx.gfx, px(r, k), q * k, (x * k, y * k), light, time)?;
        host.Children()?.InsertAbove(&v, &above)?;
        self.gone.push((host, v.cast()?, Instant::now() + time));
        Ok(())
    }

    pub fn drag_icon(&self, cx: &Cx, tile: &smooth_core::start::Tile) -> Result<DragIcon> {
        let layer = cx.gfx.layer()?;
        layer.paint(DRAG_SIZE, DRAG_SIZE, cx.scale, |p| views::start::drag_icon(&Ui::new(p, cx.st, cx.ctx), tile))?;
        layer.visual.SetOpacity(0.85)?;
        self.above.Children()?.InsertAtTop(&layer.visual)?;
        Ok(DragIcon { host: self.above.clone(), layer })
    }

    pub fn levels(&self, v: &[f32; 5], time: Duration) {
        if let Some(w) = &self.wave {
            let _ = w.2.set(v, time);
        }
    }
    /// How much is done, in `time`.
    pub fn run(&self, done: f32, time: Duration) {
        if let Some(w) = &self.run {
            let _ = w.2.to(done, time);
        }
    }
    pub fn has_wave(&self) -> bool {
        self.wave.is_some()
    }

    /// What is at a point of the page. Later spots lie on top of earlier ones.
    pub fn hit(&self, x: f32, y: f32) -> Option<Place> {
        for (b, place) in [(&self.body, Place::Body as fn(usize) -> Place), (&self.day, Place::Day)] {
            if let Some(b) = b.as_ref().filter(|b| b.area.contains(x, y)) {
                let (bx, by) = (x - b.area.x, y - b.area.y + b.scroll);
                return b.out.spots.iter().rposition(|s| s.r.contains(bx, by)).map(place);
            }
        }
        self.out.spots.iter().rposition(|s| s.r.contains(x, y)).map(Place::Chrome)
    }
    /// Grid position including the gutters, in the same coordinates as the painted cells.
    pub fn pin_cell(&self, x: f32, y: f32) -> Option<Zone> {
        let b = self.body.as_ref().filter(|b| b.area.contains(x, y))?;
        let (x, y) = (x - b.area.x, y - b.area.y + b.scroll);
        let (i, r) = b.out.pin_cells.iter().enumerate().find(|(_, r)| r.contains(x, y))?;
        let along = (x - r.x) / r.w;
        Some(Zone::at(i, if b.rtl { 1.0 - along } else { along }, (y - r.y) / r.h))
    }
    pub fn spot(&self, p: Place) -> Option<&Spot> {
        match p {
            Place::Chrome(i) => self.out.spots.get(i),
            Place::Body(i) | Place::Day(i) => self.part(p)?.out.spots.get(i),
        }
    }
    /// Where a spot is on the page, scrolling included.
    pub fn place(&self, p: Place) -> Option<Rect> {
        let r = self.spot(p)?.r;
        Some(self.part(p).map_or(r, |b| r.offset(b.area.x, b.area.y - b.scroll)))
    }
    /// Whether a place can be seen, or has been scrolled away. `r` is where it is on the page.
    pub fn in_view(&self, p: Place, r: Rect) -> bool {
        self.part(p).is_none_or(|b| r.bottom() > b.area.y + 2.0 && r.y < b.area.bottom() - 2.0)
    }
    /// All places in reading order: what is above a scrolled part, the part itself, the rest.
    pub fn order(&self) -> Vec<Place> {
        let mut chrome: Vec<usize> = (0..self.out.spots.len()).collect();
        let mut all = vec![];
        for (b, place) in [(&self.body, Place::Body as fn(usize) -> Place), (&self.day, Place::Day)] {
            let Some(b) = b else { continue };
            let (top, bottom) = chrome.into_iter().partition(|i| self.out.spots[*i].r.y < b.area.y);
            chrome = bottom;
            all.extend(Vec::into_iter(top).map(Place::Chrome).chain((0..b.out.spots.len()).map(place)));
        }
        all.extend(chrome.into_iter().map(Place::Chrome));
        all
    }
    /// The place of a field's text on the page and the size of its letters.
    pub fn edit(&self, f: Field) -> Option<(Rect, f32)> {
        let find = |o: &Out| o.edits.iter().find(|e| e.0 == f).map(|e| (e.1, e.2));
        find(&self.out).or_else(|| {
            let b = self.body.as_ref()?;
            find(&b.out).map(|(r, s)| (r.offset(b.area.x, b.area.y - b.scroll), s))
        })
    }
    /// The caret on the page, for input methods.
    pub fn caret(&self) -> Option<Rect> {
        self.out.caret.or_else(|| {
            let b = self.body.as_ref()?;
            b.out.caret.map(|r| r.offset(b.area.x, b.area.y - b.scroll))
        })
    }

    pub fn hover(&mut self, cx: &Cx, p: Option<Place>) -> Result<()> {
        // What stays has a highlight of its own, which stays too.
        let inner = p.and_then(|p| self.in_still(p));
        for (n, s) in self.still.iter_mut().enumerate() {
            s.hover(cx, inner.filter(|i| i.0 == n).map(|i| i.1))?;
        }
        let p = p.filter(|_| inner.is_none());
        if let Some(t) = &mut self.tab {
            return t.shine(cx.motion, t.on, p.is_some());
        }
        let k = cx.scale;
        let glow = p.and_then(|p| self.spot(p).and_then(|s| Some((p, s.hug.unwrap_or(s.r), s.glow?))));
        let hug = p.and_then(|p| self.spot(p)?.hug).filter(|_| cx.st.cfg.bar.magnify && !cx.motion.reduced);
        // It is simply where the pointer is, on everything there is. Nothing slides after it.
        let time = cx.motion.content_in().mul_f32(0.6);
        match glow {
            Some((Place::Chrome(_), r, q)) => {
                if self.hover.is_none() {
                    let mut f = hover(cx, (self.size.w, self.size.h))?;
                    if hug.is_some() {
                        let edge = cx.st.cfg.bar.edge;
                        let room = (views::bar::HUG * k).round();
                        f = f.magnified(cx.lens, views::bar::growth(cx.st, k), room, edge.turn((self.size.w, self.size.h)).1, edge.upright())?;
                    }
                    self.root.Children()?.InsertAbove(&f.visual, &self.face()?)?;
                    self.hover = Some(f);
                }
                let f = self.hover.as_ref().unwrap();
                let r = px(r, k);
                f.go(r, q * k, None, time)?;
            }
            Some((p, r, q)) => {
                if let Some(b) = self.part(p) {
                    let r = px(r, k);
                    b.hover.go(r, q * k, None, time)?;
                }
            }
            None => {}
        }
        let on = glow.map(|g| g.0);
        // Over nothing it may only be on its way to the next one.
        let wait = if on.is_some() { Duration::ZERO } else { time.mul_f32(0.5) };
        if let Some(f) = self.hover.as_ref().filter(|_| !matches!(on, Some(Place::Chrome(_)))) {
            f.hide_after(time, wait)?;
        }
        if let Some(b) = self.body.as_ref().filter(|_| !matches!(on, Some(Place::Body(_)))) {
            b.hover.hide_after(time, wait)?;
        }
        if let Some(b) = self.day.as_ref().filter(|_| !matches!(on, Some(Place::Day(_)))) {
            b.hover.hide_after(time, wait)?;
        }
        Ok(())
    }

    /// The frame that shows where the keyboard is.
    pub fn focus(&mut self, cx: &Cx, w: &What, p: Option<Place>) -> Result<()> {
        if let Some(f) = &self.focus {
            f.hide(Duration::ZERO)?;
        }
        for f in [&self.body, &self.day].into_iter().flatten().filter_map(|b| b.focus.as_ref()) {
            f.hide(Duration::ZERO)?;
        }
        let Some((p, r, q)) = p.and_then(|p| self.spot(p).map(|s| (p, s.r, s.glow.unwrap_or(10.0)))) else { return Ok(()) };
        let k = cx.scale;
        let make = |w: f32, h: f32| Frame::new(cx.gfx, (w, h), (2.0 * k).round(), cx.st.pal.text);
        match p {
            Place::Chrome(_) => {
                if self.focus.is_none() {
                    let f = make(self.size.w, self.size.h)?;
                    self.root.Children()?.InsertAtTop(&f.visual)?;
                    self.focus = Some(f);
                }
                self.focus.as_ref().unwrap().go(px(r, k), q * k, None, Duration::ZERO)
            }
            Place::Body(_) | Place::Day(_) => {
                let Some(b) = (if matches!(p, Place::Day(_)) { &mut self.day } else { &mut self.body }) else { return Ok(()) };
                if b.focus.is_none() {
                    let f = make(b.area.w * k, b.total * k)?;
                    b.scroller.Children()?.InsertAtTop(&f.visual)?;
                    b.focus = Some(f);
                }
                b.focus.as_ref().unwrap().go(px(r, k), q * k, None, Duration::ZERO)?;
                b.show(cx, w, r)
            }
        }
    }

    /// Bring what is selected in the scrolled part into view.
    pub fn reveal(&mut self, cx: &Cx, w: &What) -> Result<()> {
        match self.body.as_mut().and_then(|b| Some((b.out.ring?.0, b))) {
            Some((r, b)) => b.show(cx, w, r),
            None => Ok(()),
        }
    }
    /// Scroll to a height in the list. Returns the first app from there on.
    pub fn jump(&mut self, cx: &Cx, w: &What, y: f32) -> Result<Option<Place>> {
        let Some(b) = &mut self.body else { return Ok(None) };
        b.go(cx, w, y, cx.motion.follow().map(|s| Spring::new(s.omega, 1.0)))?;
        Ok(b.out.spots.iter().position(|s| s.r.y >= y && matches!(s.act, Act::Launch(_) | Act::AppFolder(_))).map(Place::Body))
    }
    /// Bring row `i` of the list of the day into view.
    pub fn reveal_event(&mut self, cx: &Cx, w: &What, i: usize) -> Result<()> {
        match &mut self.day {
            Some(b) => b.show(cx, w, views::day_row(b.area.w, i)),
            None => Ok(()),
        }
    }
    /// Returns whether there was anything to scroll. The list of the day scrolls when the pointer is on it,
    /// the other one from anywhere on the page.
    pub fn scroll(&mut self, cx: &Cx, w: &What, at: Option<(f32, f32)>, turn: crate::win::Wheel) -> Result<bool> {
        // A touchpad brings its own momentum. With a spring on top the list would trail behind the fingers.
        let spring = cx.motion.follow().filter(|_| !turn.fine).map(|s| Spring::new(s.omega, 1.0));
        match self.list(at) {
            Some(b) => b.go(cx, w, b.scroll + turn.distance(crate::win::wheel_lines(), b.area.h), spring).map(|_| true),
            None => Ok(false),
        }
    }
    fn list(&mut self, at: Option<(f32, f32)>) -> Option<&mut Body> {
        let day = self.day.as_mut().filter(|b| b.limit() > 0.0 && at.is_some_and(|(x, y)| b.area.contains(x, y)));
        day.or(self.body.as_mut()).filter(|b| b.limit() > 0.0)
    }
    /// The same with a finger that came down at `at`.
    pub fn finger(&mut self, cx: &Cx, w: &What, at: Option<(f32, f32)>, does: Pull) -> Result<bool> {
        match (self.list(at), does) {
            (None, _) => Ok(false),
            (Some(b), Pull::Stop) => b.stop(cx, w),
            (Some(b), Pull::By(d)) => b.go(cx, w, b.scroll + d, None).map(|_| true),
            (Some(b), Pull::Push(speed)) => b.push(cx, w, speed).map(|_| true),
        }
    }
    /// The edge a list is dragged by, if that is where the point is: how far down the mark it is held.
    pub fn edge(&self, x: f32, y: f32) -> Option<f32> {
        let b = self.body.as_ref().filter(|b| b.limit() > 0.0)?;
        let ((top, h), down) = (b.marked(), y - b.area.y);
        let on = rect(if b.rtl { b.area.x } else { b.area.right() - GRIP }, b.area.y, GRIP, b.area.h).contains(x, y);
        on.then(|| if (top..=top + h).contains(&down) { down - top } else { h / 2.0 })
    }
    /// The pointer has come to that edge, or left it.
    pub fn hold(&mut self, cx: &Cx, on: bool) -> Result<()> {
        let Some(b) = &mut self.body else { return Ok(()) };
        b.held = on;
        b.mark(cx.scale, None)?;
        fade(&b.thumb, None, on as u8 as f32, cx.motion.content_in(), Duration::ZERO)
    }
    /// Scroll until the mark is at `top`.
    pub fn drag(&mut self, cx: &Cx, w: &What, top: f32) -> Result<()> {
        let Some(b) = &mut self.body else { return Ok(()) };
        let room = (b.area.h - b.marked().1).max(1.0);
        b.go(cx, w, (top - b.area.y) / room * b.limit(), None)
    }

    /// All that belongs to it on the glass.
    fn layers(&self) -> Vec<&ContainerVisual> {
        let own = [&self.root, &self.above];
        own.into_iter().chain(self.still.iter().flat_map(|s| [&s.root, &s.above])).collect()
    }
    /// Let the glass start opening before revealing its contents. `stays`: what stays was there before.
    fn enter(&self, motion: Motion, (ax, ay): (f32, f32), stays: bool) -> Result<()> {
        let into = motion.content_in();
        if !into.is_zero() {
            for v in self.layers().into_iter().take(if stays { 2 } else { usize::MAX }) {
                fade(v, Some(0.0), 1.0, into, motion.content_out() / 2)?;
                v.SetCenterPoint(Vector3 { X: self.size.w * ax, Y: self.size.h * ay, Z: 0.0 })?;
                zoom(v, Some(0.95), 1.0, into * 3)?;
            }
        }
        Ok(())
    }
    fn leave(&self, time: Duration) -> Result<()> {
        self.layers().into_iter().try_for_each(|v| fade(v, None, 0.0, time, Duration::ZERO))
    }
    /// While it slides, nothing of it may show beside the glass.
    fn clip(&self, glass: &Glass, on: bool) -> Result<()> {
        self.above.Parent()?.Children()?.Remove(&self.above)?;
        if on { &glass.content } else { &glass.above }.Children()?.InsertAtTop(&self.above)
    }
    fn no_caret(&mut self) {
        if let Some(c) = self.caret.take() {
            self.drop_part(&c.visual);
        }
    }
    /// Become a single picture. From now on there is one thing to move, however much is on the page.
    fn freeze(&mut self, gfx: &Gfx, glass: &Glass, k: f32) -> Result<()> {
        if let Some((_, _, m)) = &self.marquee {
            m.stop()?;
        }
        self.no_caret();
        self.still.iter_mut().for_each(Page::no_caret);
        let whole = gfx.compositor.CreateContainerVisual()?;
        whole.SetSize(Vector2 { X: self.size.w, Y: self.size.h })?;
        for v in self.layers() {
            v.StopAnimation(h!("Offset"))?;
            v.SetOffset(Vector3::default())?;
            v.Parent()?.Children()?.Remove(v)?;
            whole.Children()?.InsertAtTop(v)?;
        }
        // What is tied to the end of the glass is tied to this picture of it instead.
        for s in self.still.iter().filter(|s| s.tied.is_some()) {
            let at = Vector3 { X: (s.at.0 * k).round(), Y: (s.at.1 * k).round(), Z: 0.0 };
            s.root.SetOffset(at)?;
            s.above.SetOffset(at)?;
        }
        let p: ContainerVisual = gfx.picture(&whole.cast()?, self.size.w, self.size.h)?.cast()?;
        glass.pin(&p, self.size.w, self.size.h, &self.slide)?;
        glass.content.Children()?.InsertAtTop(&p)?;
        self.picture = Some(p);
        Ok(())
    }
    fn remove(&self, glass: &Glass) {
        if let Some(p) = &self.picture {
            let _ = glass.content.Children().and_then(|c| c.Remove(p));
            return;
        }
        for v in self.layers() {
            let _ = v.Parent().and_then(|p| p.Children()).and_then(|c| c.Remove(v));
        }
    }
    /// Show the next picture of an icon that moves, if it is here.
    fn picture(&mut self, id: u32, b: &Rc<Bitmap>, last: bool) -> bool {
        match self.scenes.iter_mut().find_map(|p| p.it.take(id, b, last).then_some(p)) {
            Some(p) => p.paint().is_ok(),
            None => self.still.iter_mut().any(|s| s.picture(id, b, last)),
        }
    }
    fn tick(&mut self, now: Instant) -> Option<Instant> {
        // Touching the compositor without need would wake this thread again, forever.
        self.gone.retain(|(host, v, t)| {
            if now >= *t {
                let _ = host.Children().and_then(|c| c.Remove(v));
            }
            now < *t
        });
        self.gone.iter().map(|g| g.2).min()
    }
}

/// The next content comes in from this side, `(1.0, 0.0)` being the right one, and pushes out what is there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Turn {
    pub from: (f32, f32),
    pub path: Path,
}
impl Turn {
    pub fn new(m: Motion, from: (f32, f32)) -> Option<Turn> {
        let path = if from.0 != 0.0 { m.switch() } else { m.slide().into() };
        (path != Path::Jump).then_some(Turn { from, path })
    }
    /// Something new in the same island: it comes from below, and what was there goes out at the top.
    pub fn news(m: Motion, back: bool) -> Option<Turn> {
        let path = m.switch();
        (path != Path::Jump).then_some(Turn { from: (0.0, if back { -1.0 } else { 1.0 }), path })
    }
}

/// So many dots are to be seen at most. The others are scrolled to.
const DOTS: usize = 4;

/// The dots in physical pixels. All numbers are whole, and `thick`, `long` and `small` odd or even together, so that
/// every dot has the same smooth edge all around.
struct DotSizes {
    thick: f32,
    long: f32,
    /// At an end where the list goes on.
    small: f32,
    /// From one dot to the next one. The long one pushes those after it further away.
    pitch: f32,
    /// From the end of the island to their middle.
    at: f32,
}
impl DotSizes {
    fn new(k: f32) -> DotSizes {
        let thick = (4.4 * k).round().max(3.0);
        let half = thick % 2.0 / 2.0;
        DotSizes { thick, long: thick + (2.9 * k).round() * 2.0, small: thick - (thick / 4.0).floor() * 2.0, pitch: thick + (3.5 * k).round(), at: (views::bar::DOTS_AT * k).round() + half }
    }
    /// How large dot `i` of `n` is, and how much further it is than its place, as formulas in which `q` is that place, 0
    /// being the first one that can be seen. Beyond the ends it goes to nothing, and right before them it is small, unless
    /// there is no other after it. What it loses there it keeps away from the end, not from the next dot.
    fn size(&self, i: usize, n: usize, q: &str) -> (String, String) {
        let r = self.small / self.thick;
        let end = |last: bool, q: String| {
            let all = if last { format!("1 + {q}") } else { format!("Min({r} * (1 + {q}), {r} + {} * {q})", 1.0 - r) };
            format!("Clamp({all}, 0, 1)")
        };
        let (a, b) = (end(i == 0, q.into()), end(i + 1 == n, format!("({} - {q})", DOTS - 1)));
        (format!("Min({a}, {b})"), format!("{} * ({b} - {a})", self.thick / 2.0))
    }
}

/// Tells that there is more to scroll to, and where one is. It lies on the glass, not on a page, so it stays while
/// those change.
struct Dots {
    host: ContainerVisual,
    all: Vec<Stroke>,
    /// How far the list of them is scrolled, and the first one to be seen.
    list: Slide,
    from: usize,
    pitch: f32,
    /// Which one of how many, and whether they lie beside each other.
    now: (usize, usize, bool),
    seen: bool,
}
impl Dots {
    fn new(cx: &Cx, glass: &Glass, now: (usize, usize, bool)) -> Result<Dots> {
        let (c, d, (_, n, flat)) = (&cx.gfx.compositor, DotSizes::new(cx.scale), now);
        let (host, strip, list) = (c.CreateContainerVisual()?, c.CreateContainerVisual()?, Slide::new(cx.gfx)?);
        let half = d.thick % 2.0 / 2.0;
        // Where the first one is: they are around the middle.
        let first = half + (d.thick / 2.0).floor() - (((n.min(DOTS) - 1) as f32 * d.pitch + d.long) / 2.0).floor();
        match (flat, cx.st.rtl) {
            (true, _) => glass.hold(&host, (0.5, 1.0), (first, half - (d.at / 1.5).round()), None)?,
            (false, true) => glass.hold(&host, (0.0, 0.5), (d.at, first), None)?,
            (false, false) => glass.hold(&host, (1.0, 0.5), (-d.at, first), None)?,
        }
        list.carries(&strip)?;
        host.Children()?.InsertAtTop(&strip)?;
        let line = Line { thick: d.thick, long: d.long, flat, colors: (cx.st.pal.faint, cx.st.pal.accent) };
        let mut all = vec![];
        for i in 0..n {
            let by = i as f32 * d.pitch;
            let (size, off) = d.size(i, n, &format!("({i} + l.{} / {})", if flat { "x" } else { "y" }, d.pitch));
            let s = Stroke::new(cx.gfx, line, (n > DOTS).then_some((&list, size.as_str())))?;
            s.place(by, (n > DOTS).then_some((&list, off.as_str())))?;
            strip.Children()?.InsertAtTop(&s.visual)?;
            all.push(s);
        }
        host.SetOpacity(0.0)?;
        glass.above.Children()?.InsertAtTop(&host)?;
        let mut d = Dots { host, all, list, from: 0, pitch: d.pitch, now, seen: false };
        d.go(Path::Jump)?;
        Ok(d)
    }
    /// The one of what is shown grows, while the one before becomes a dot again, and the list follows.
    fn go(&mut self, how: Path) -> Result<()> {
        let (at, n, flat) = self.now;
        self.from = scrolled(self.from, at, n);
        let by = -(self.from as f32) * self.pitch;
        self.list.go(Instant::now(), if flat { (by, 0.0) } else { (0.0, by) }, how, Duration::ZERO)?;
        self.all.iter_mut().enumerate().try_for_each(|(i, s)| s.stand(i, at, how))
    }
    fn remove(&self, glass: &Glass) {
        let _ = glass.above.Children().and_then(|c| c.Remove(&self.host));
    }
}
/// The first dot to be seen, if it was `from` until now: only as far as it takes to have one more beside `at` in sight.
fn scrolled(from: usize, at: usize, n: usize) -> usize {
    let last = n.saturating_sub(DOTS);
    from.min(at.saturating_sub(1)).max((at + 2).min(n).saturating_sub(DOTS)).min(last)
}

struct Old {
    what: What,
    /// See `views::Key`.
    shell: String,
    page: Page,
    until: Instant,
}

pub struct Surface {
    pub what: What,
    key: views::Key,
    /// The list under the chrome changed since anyone asked: places have new numbers.
    pub swapped: bool,
    pub glass: Glass,
    pub page: Page,
    dots: Option<Dots>,
    /// Pages on their way out.
    old: Vec<Old>,
    /// The page is still sliding in.
    slides: bool,
    /// What changed meanwhile, to be painted when it is there.
    owed: u32,
    /// Until then the content is cut to the glass.
    cut: Option<Instant>,
    /// The middle of what it belongs to, in units of the interface.
    pub owner: f32,
    /// Where it is or is heading, in units of the interface.
    pub rect: Rect,
    /// Where on it the buttons of its island are, if it is a panel that keeps them.
    pub row: Option<Rect>,
}

impl Surface {
    /// `anchor`: the point that stays while the glass grows.
    pub fn new(cx: &Cx, style: &GlassStyle, overlay: (f32, f32), what: &What, r: Rect, anchor: (f32, f32), row: Option<Rect>) -> Result<Surface> {
        let glass = Glass::new(cx.gfx, overlay)?;
        if matches!(what, What::Menu(_) | What::StartFolder(_)) {
            glass.over()?;
        }
        glass.style(style, &cx.st.pal)?;
        glass.set_anchor(anchor.0, anchor.1)?;
        let mut s = Surface {
            what: what.clone(),
            key: views::key(cx.st, what, cx.ctx.monitor),
            swapped: false,
            page: Page::new(cx, &glass)?,
            glass,
            old: vec![],
            dots: None,
            slides: false,
            owed: 0,
            cut: None,
            owner: cx.st.cfg.bar.edge.turn(r.center_point()).0,
            rect: r,
            row,
        };
        s.page.row = row;
        s.glass.move_to(s.shape(cx, r), None)?;
        s.page.paint(cx, &s.glass, what, r, false)?;
        Ok(s)
    }
    fn shape(&self, cx: &Cx, r: Rect) -> Shape {
        Shape { rect: px(r, cx.scale), radius: if self.row.is_some() { 24.0 * cx.st.cfg.look.corners / 100.0 } else { views::radius(cx.st, &self.what, (r.w, r.h)) } * cx.scale }
    }
    /// Whether showing `what` turns the page, although it is the same island or panel.
    /// Light up what is pointed at.
    pub fn hover(&mut self, cx: &Cx, p: Option<Place>) -> Result<()> {
        // In the pill one thing pushes out the other. Its light is not a part of either.
        let whole = |r: Rect| r.w >= self.rect.w - 0.5 && r.h >= self.rect.h - 0.5;
        let all = cx.st.pal.edge.is_none() && self.what == What::Island(Island::Pill) && p.and_then(|p| self.page.place(p)).is_some_and(whole);
        self.glass.shine(all.then_some(cx.st.pal.glow), cx.motion.content_in().mul_f32(0.6))?;
        self.page.hover(cx, p.filter(|_| !all))
    }
    /// Show which one of how many this is, if there are several. `flat`: beside each other.
    pub fn dots(&mut self, cx: &Cx, which: Option<(usize, usize)>, flat: bool) -> Result<()> {
        let Some((at, n)) = which else {
            let Some(d) = self.dots.as_mut().filter(|d| d.seen) else { return Ok(()) };
            d.seen = false;
            return fade(&d.host, None, 0.0, cx.motion.content_out(), Duration::ZERO);
        };
        let now = (at, n, flat);
        if self.dots.as_ref().is_some_and(|d| d.seen && d.now == now) {
            return Ok(());
        }
        let was = self.dots.as_ref().is_some_and(|d| d.seen);
        if self.dots.as_ref().is_none_or(|d| (d.now.1, d.now.2) != (n, flat)) {
            if let Some(d) = self.dots.take() {
                d.remove(&self.glass);
            }
            self.dots = Some(Dots::new(cx, &self.glass, now)?);
        }
        let d = self.dots.as_mut().unwrap();
        (d.now, d.seen) = (now, true);
        d.go(if was { cx.motion.switch() } else { Path::Jump })?;
        if was {
            d.host.SetOpacity(1.0)
        } else {
            fade(&d.host, None, 1.0, cx.motion.content_in(), Duration::ZERO)
        }
    }
    pub fn has_news(&self, cx: &Cx, what: &What) -> bool {
        self.what == *what && views::change(&self.key, &views::key(cx.st, what, cx.ctx.monitor)) == views::Change::Page
    }
    /// Find the icon on the current page, including its scroll offset and monitor scale.
    pub fn folder_icon(&self, id: u32, scale: f32) -> Option<Shape> {
        let body = self.page.body.as_ref()?;
        let index = body.out.spots.iter().position(|s| matches!(s.act, Act::StartTile(Tile::Folder(f)) if f == id))?;
        let at = Place::Body(index);
        let icon = views::start::tile_icon(self.page.place(at)?);
        self.page.in_view(at, icon).then(|| Shape { rect: px(icon.offset(self.rect.x, self.rect.y), scale), radius: views::start::FOLDER_RADIUS * scale })
    }
    pub fn unfold(&self, cx: &Cx, icon: Option<Shape>) -> Result<()> {
        if self.glass.leaving() {
            // Reverse both fades and the shape spring without jumping back to the icon.
            for v in self.page.layers() {
                fade(v, None, 1.0, cx.motion.content_in(), Duration::ZERO)?;
            }
        } else {
            if let Some(from) = icon.filter(|_| !cx.motion.reduced) {
                self.glass.move_to(from, None)?;
            }
            self.page.enter(cx.motion, self.glass.anchor(), false)?;
        }
        self.glass.move_to(self.shape(cx, self.rect), cx.motion.panel())?;
        self.glass.fade_in(cx.motion.content_in())
    }
    pub fn fold(&self, motion: Motion, icon: Option<Shape>) -> Result<()> {
        let out = motion.content_out();
        // When Start itself is going away, the icon is no longer there.
        let Some(to) = icon else { return self.glass.fade_out(out) };
        self.page.leave(out)?;
        self.glass.move_to(to, motion.retreat())?;
        self.glass.fade_out(self.glass.left(Instant::now()))
    }
    /// Show `what` at `r`. Paints only when `dirty` touches what is shown.
    pub fn update(&mut self, cx: &Cx, what: &What, r: Rect, dirty: u32, springs: impl Into<Pair>, turn: Option<Turn>) -> Result<()> {
        self.hang(cx, what)?;
        self.page.row = self.row;
        let topics = views::topics(what) | if self.row.is_some() { views::topics(&What::Island(Island::Status)) } else { 0 };
        let key = views::key(cx.st, what, cx.ctx.monitor);
        let mut change = views::change(&self.key, &key);
        let other = self.what != *what;
        // The words of a bubble that stays where it is simply change.
        let stays = matches!(what, What::Tip(_)) && (self.rect.cx() - r.cx()).abs() < 1.0 && self.rect.y == r.y;
        if change == views::Change::InPlace && other && !stays && !views::flows(&self.what, what) {
            change = views::Change::Page;
        }
        let before = (std::mem::replace(&mut self.what, what.clone()), self.key.shell.clone());
        // Pages of the same panel lie next to each other.
        let aside = (key.at - self.key.at).signum() as f32;
        let turn = turn.or_else(|| Turn::new(cx.motion, (aside, 0.0)).filter(|_| !other && aside != 0.0));
        // The glass goes along with what is in it.
        let springs = match turn {
            Some(t) if matches!(t.path, Path::Drawn { .. }) && change == views::Change::Page => t.path.into(),
            _ => springs.into(),
        };
        let sized = (px(r, cx.scale).w, px(r, cx.scale).h) != (self.page.size.w, self.page.size.h);
        if change == views::Change::Content {
            // The chrome is painted again where it stands; only the list cross-fades.
            self.key = key;
            self.swapped = true;
            self.page.paint(cx, &self.glass, what, r, true)?;
        } else if change == views::Change::Page {
            self.key = key;
            let turn = turn.filter(|_| !cx.motion.reduced);
            let ring = self.page.ring.as_ref().filter(|_| turn.is_none()).and_then(|f| f.at());
            let mut next = Page::new(cx, &self.glass)?;
            next.row = self.row;
            let still = views::still(cx.st, &cx.gfx.shared, cx.ctx, what, self.row.is_some());
            let same = self.page.still.first().and_then(|s| s.part) == still.first().copied();
            let kept = if same && (!other || matches!(still[..], [Still::Button(_), ..])) { std::mem::take(&mut self.page.still) } else { vec![] };
            let stays = !kept.is_empty();
            next.still = kept;
            next.tabs = self.page.tabs.take_if(|_| stays);
            let mut fill = || -> Result<()> {
                // The selection frame crosses over from the old page.
                if let Some(at) = ring {
                    let f = Frame::new(cx.gfx, (px(r, cx.scale).w, px(r, cx.scale).h), (2.0 * cx.scale).round(), cx.st.pal.accent)?;
                    f.go(at, 12.0 * cx.scale, None, Duration::ZERO)?;
                    next.root.Children()?.InsertAtTop(&f.visual)?;
                    next.size = px(r, cx.scale);
                    self.glass.pin(&next.root, next.size.w, next.size.h, &next.slide)?;
                    self.glass.pin(&next.above, next.size.w, next.size.h, &next.slide)?;
                    next.ring = Some(f);
                }
                next.paint(cx, &self.glass, what, r, false)
            };
            // Half a page must not stay behind.
            fill().inspect_err(|_| next.remove(&self.glass))?;
            if let Some(t) = turn {
                self.turn((cx.gfx, cx.scale), before, next, stays, t)?;
                self.head_for(cx, r, springs)?;
                if t.from == (0.0, 0.0) {
                    // It only gets covered, which takes as long as the glass does.
                    let there = self.cut.unwrap_or_else(Instant::now);
                    self.old.iter_mut().for_each(|o| o.until = o.until.max(there));
                }
                return Ok(());
            }
            let out = cx.motion.content_out();
            // The pages change places even if they do not move: one of them would stay for good.
            let entered = next.enter(cx.motion, self.glass.anchor(), stays);
            let was = std::mem::replace(&mut self.page, next);
            let left = was.leave(out);
            self.old.push(Old { what: before.0, shell: before.1, page: was, until: Instant::now() + out });
            entered.and(left)?;
        } else if self.slides && !sized && !other && dirty & topics & (topic::EDIT | topic::VIEW | topic::SEARCH) == 0 {
            // Painting takes longer than a frame. What nobody waits for can come after the slide.
            self.owed |= dirty & topics;
        } else if sized || other || dirty & topics != 0 {
            self.page.paint(cx, &self.glass, what, r, false)?;
        }
        self.head_for(cx, r, springs)
    }
    /// While the pill only says something else, what is on it keeps to the end where the dots are, or the buttons would cross
    /// them on their way. As a panel it opens from its middle like all others.
    fn hang(&self, cx: &Cx, next: &What) -> Result<()> {
        let (pill, edge) = (What::Island(Island::Pill), cx.st.cfg.bar.edge);
        if self.what != pill || edge.upright() {
            return Ok(());
        }
        let (middle, down) = edge.anchor();
        let to = match cx.st.rtl {
            _ if *next != pill => middle,
            true => 0.0,
            false => 1.0,
        };
        // On the way its pages are not as wide as the glass, and would jump.
        if self.glass.anchor().0 == to || !self.glass.settled(Instant::now()) {
            return Ok(());
        }
        self.glass.set_anchor(to, down)
    }
    /// What moves is cut to the glass until it has arrived.
    fn head_for(&mut self, cx: &Cx, r: Rect, springs: impl Into<Pair>) -> Result<()> {
        self.rect = r;
        self.glass.move_to(self.shape(cx, r), springs)?;
        let now = Instant::now();
        let there = self.old.iter().map(|o| o.until).fold(now + self.glass.left(now), Instant::max);
        self.cut = (there > now).then_some(there);
        self.glass.cut(self.cut.is_some())
    }
    /// What is still to be painted, once nothing slides any more.
    pub fn owed(&mut self) -> u32 {
        if self.slides {
            0
        } else {
            std::mem::take(&mut self.owed)
        }
    }
    /// All pages hang together like a strip of film. The next one is put at the end of it, and the whole
    /// strip moves until that one is in its place. Turning round halfway needs nothing special then.
    /// `stays`: what stays was there before, and is not part of it.
    fn turn(&mut self, (gfx, k): (&Gfx, f32), before: (What, String), mut next: Page, stays: bool, t: Turn) -> Result<()> {
        let now = Instant::now();
        let (dx, dy) = t.from;
        let here = self.page.slide.at(now);
        let by = match self.old.iter().position(|o| (&o.what, &o.shell) == (&self.what, &self.key.shell)) {
            // It has not even left yet.
            Some(i) => {
                let o = self.old.remove(i);
                o.page.remove(&self.glass);
                let at = o.page.slide.at(now);
                (at.0 - here.0, at.1 - here.1)
            }
            // The middles of pages lie above each other across. The other way their edges do, the one the glass
            // rests on, so the way is as long as the page that has that edge beside the other page.
            None => {
                let end = self.old.iter().map(|o| &o.page).chain([&self.page]).map(|p| p.slide.at(now).0 * dx + p.size.w / 2.0).fold(f32::MIN, f32::max);
                let across = if dx == 0.0 { 0.0 } else { dx * (end + next.size.w / 2.0) - here.0 };
                let below = (dy > 0.0) == (self.glass.anchor().1 > 0.5);
                (across, dy * if below { next.size.h } else { self.page.size.h })
            }
        };
        let still = next.still.iter_mut().filter(|_| !stays).map(|s| &mut s.slide);
        for s in [&mut next.slide].into_iter().chain(still) {
            s.x = self.page.slide.x.shifted(by.0);
            s.y = self.page.slide.y.shifted(by.1);
            s.go(now, (0.0, 0.0), t.path, Duration::ZERO)?;
        }
        let way = (here.0 + by.0, here.1 + by.1);
        next.clip(&self.glass, true)?;
        let mut page = std::mem::replace(&mut self.page, next);
        page.freeze(gfx, &self.glass, k)?;
        self.old.push(Old { what: before.0, shell: before.1, page, until: now });
        for o in &mut self.old {
            let at = o.page.slide.at(now);
            o.page.slide.go(now, (at.0 - way.0, at.1 - way.1), t.path, Duration::ZERO)?;
            o.until = now + o.page.slide.left(now);
        }
        self.slides = true;
        Ok(())
    }
    /// Colours or sizes changed: start over, without a transition.
    pub fn redo(&mut self, cx: &Cx, style: &GlassStyle) -> Result<()> {
        self.glass.style(style, &cx.st.pal)?;
        for o in self.old.drain(..) {
            o.page.remove(&self.glass);
        }
        self.slides = false;
        if let Some(d) = self.dots.take() {
            d.remove(&self.glass);
            self.dots(cx, d.seen.then_some((d.now.0, d.now.1)), d.now.2)?;
        }
        let mut next = Page::new(cx, &self.glass)?;
        next.row = self.row;
        next.paint(cx, &self.glass, &self.what, self.rect, false).inspect_err(|_| next.remove(&self.glass))?;
        if let (Some(b), Some(old)) = (&mut next.body, &self.page.body) {
            b.resume(cx, &self.what, old.scroll).inspect_err(|_| next.remove(&self.glass))?;
        }
        if let (Some(b), Some(old)) = (&mut next.day, &self.page.day) {
            b.resume(cx, &self.what, old.scroll)?;
        }
        std::mem::replace(&mut self.page, next).remove(&self.glass);
        Ok(())
    }
    /// A point of the overlay as a point of the page, if it is on this glass.
    pub fn local(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        self.rect.contains(x, y).then_some((x - self.rect.x, y - self.rect.y))
    }
    pub fn picture(&mut self, id: u32, b: &Rc<Bitmap>, last: bool) -> bool {
        self.page.picture(id, b, last)
    }
    pub fn tick(&mut self, now: Instant) -> Option<Instant> {
        let glass = &self.glass;
        self.old.retain(|o| {
            if now >= o.until {
                o.page.remove(glass);
            }
            now < o.until
        });
        if self.slides && self.old.is_empty() {
            self.slides = false;
            let _ = self.page.clip(glass, false);
        }
        if self.cut.is_some_and(|t| now >= t) {
            self.cut = None;
            let _ = glass.cut(false);
        }
        let a = self.glass.tick(now).ok().flatten();
        let b = self.page.tick(now);
        self.old.iter().map(|o| o.until).chain(self.cut).chain(a).chain(b).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn what_got_stuck_on_its_way_is_put_in_place() {
        use crate::ui::tests::{screen, state, Easel};
        use windows::Win32::UI::WindowsAndMessaging::*;
        let easel = Easel::new();
        let (st, lens, k) = (state(), Lens::new(&easel.gfx).unwrap(), 1.5);
        let cx = Cx { gfx: &easel.gfx, st: &st, motion: Motion::default(), ctx: screen(1080.0), scale: k, lens: &lens };
        let style = GlassStyle::new(&easel.gfx, smooth_compose::Backdrop::Solid, k, (1.0, 1.0), (0.0, 1.0)).unwrap();
        let s = Surface::new(&cx, &style, (2880.0, 1620.0), &What::Island(smooth_core::config::Island::Apps), rect(100.0, 1000.0, 60.0, 48.0), (0.5, 0.5), None).unwrap();
        let mark = &s.page.sprites[views::bar::START];
        let (holder, picture) = mark.pic.as_ref().unwrap();
        let (all, at): ([Visual; 2], _) = ([picture.visual.cast().unwrap(), holder.cast().unwrap()], px(mark.sprite.r, k));
        // The numbers of what runs in the compositor only come back while messages are handled.
        let become_so = |want: [(f32, f32, f32, f32); 2]| {
            let now = || all.each_ref().map(|v| (v.Scale().unwrap(), v.Offset().unwrap())).map(|(s, o)| (s.X, s.Y, o.X, o.Y));
            let until = Instant::now() + Duration::from_secs(10);
            while now() != want && Instant::now() < until {
                let mut m = MSG::default();
                while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
                    unsafe { DispatchMessageW(&m) };
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(now(), want);
        };
        // The lens sees to the size of the holder.
        for (v, small) in all.iter().zip([0.25, 1.0]) {
            for (name, to) in [(h!("Offset.X"), 7.0), (h!("Offset.Y"), 9.0), (h!("Scale.X"), small), (h!("Scale.Y"), small)].into_iter().take(if small < 1.0 { 4 } else { 2 }) {
                go(v, name, None, to, None, Duration::ZERO).unwrap();
            }
        }
        become_so([(0.25, 0.25, 7.0, 9.0), (1.0, 1.0, 7.0, 9.0)]);
        s.page.settle(k).unwrap();
        become_so([(1.0, 1.0, 0.0, 0.0), (1.0, 1.0, at.x, at.y)]);
    }
    #[test]
    fn the_mark_of_start_turns_around_its_middle_after_a_picture_too() {
        let easel = crate::ui::tests::Easel::new();
        let (st, lens) = (crate::ui::tests::state(), Lens::new(&easel.gfx).unwrap());
        let motion = Motion { style: Default::default(), speed: Default::default(), reduced: true };
        let cx = Cx { gfx: &easel.gfx, st: &st, motion, ctx: crate::ui::tests::screen(1080.0), scale: 1.0, lens: &lens };
        let glass = Glass::new(&easel.gfx, (1920.0, 1080.0)).unwrap();
        let mut page = Page::new(&cx, &glass).unwrap();
        let mut middle = |draw| {
            page.out.sprites = vec![Sprite { key: "start:".into(), r: rect(10.0, 10.0, 24.0, 24.0), draw, badge: None, magnify: true }];
            page.sprites(&cx).unwrap();
            let c = page.sprites["start:"].pic.as_ref().unwrap().1.visual.CenterPoint().unwrap();
            (c.X, c.Y)
        };
        // A picture stands on the edge of the screen.
        let picture = || Drawn::Letter("a".into());
        assert_eq!(middle(picture()), (12.0, 24.0));
        assert_eq!(middle(Drawn::Mark), (12.0, 12.0));
        assert_eq!(middle(picture()), (12.0, 24.0));
    }
    #[test]
    fn strips_meet_without_sharing_a_pixel() {
        for screen in [1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 3.0] {
            for size in [0.88, 1.0, 1.14, 1.3] {
                let k: f32 = screen * size;
                for i in 0..20 {
                    let (y, h) = strip(i, 1e5, k);
                    let next = strip(i + 1, 1e5, k).0;
                    assert_eq!((y * k).round() + (h * k).ceil(), (next * k).round(), "strip {i} at {k}");
                    assert!(((y * k) - (y * k).round()).abs() < 0.01);
                }
            }
        }
    }

    #[test]
    fn the_dots_scroll_so_that_there_is_one_beside_the_long_one() {
        let run = |n: usize, all: &[usize]| all.iter().scan(0, |from, at| Some(std::mem::replace(from, scrolled(*from, *at, n))).map(|_| *from)).collect::<Vec<_>>();
        assert_eq!(run(4, &[0, 1, 2, 3, 0]), [0; 5]);
        assert_eq!(run(7, &[0, 1, 2, 3, 4, 5, 6]), [0, 0, 0, 1, 2, 3, 3]);
        // The way back begins with those in sight.
        assert_eq!(run(7, &[6, 5, 4, 3, 2, 1, 0, 6]), [3, 3, 3, 2, 1, 0, 0, 3]);
    }
    #[test]
    fn dots_lie_on_whole_pixels_at_every_scale() {
        for screen in [1.0, 1.25, 1.5, 1.75, 2.0, 3.0] {
            for size in [0.88, 1.0, 1.14, 1.3] {
                let d = DotSizes::new(screen * size);
                assert!([d.thick, d.long, d.small, d.pitch].iter().all(|x| x.fract() == 0.0));
                assert!((d.long - d.thick) % 2.0 == 0.0 && (d.thick - d.small) % 2.0 == 0.0 && d.small * 2.0 >= d.thick);
                assert!((d.at - d.thick / 2.0).fract() == 0.0);
                assert!(d.pitch - d.thick >= 2.0, "{screen} {size}");
            }
        }
        assert_eq!(DotSizes::new(1.14).thick, 5.0);
    }
    #[test]
    fn ring_skips_glide_when_live_thumbnails_are_present() {
        let s = Some(Spring::new(18.0, 0.9));
        assert_eq!(ring_spring(s, false), s);
        assert_eq!(ring_spring(s, true), None);
        assert_eq!(ring_spring(None, false), None);
        assert_eq!(ring_spring(None, true), None);
    }
}
