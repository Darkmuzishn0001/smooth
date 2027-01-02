//! Small things that move on top of painted content. The compositor runs all of them; once
//! started they cost the program nothing. Sizes are physical pixels.
use crate::gfx::{Gfx, Layer};
use crate::glass::{fade, go, put, single, span, ui_color};
use crate::painter::TextStyle;
use crate::springs::swing;
use smooth_motion::Spring;
use smooth_shapes::color::Color;
use smooth_shapes::{rect, Rect};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::UI::Composition::*;
use windows_numerics::{Vector2, Vector3};

fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}
fn v3(x: f32, y: f32) -> Vector3 {
    Vector3 { X: x, Y: y, Z: 0.0 }
}

/// Move a visual to a place, on a spring or at once.
pub fn glide(v: &impl Interface, x: f32, y: f32, on: Option<Spring>) -> Result<()> {
    let v: Visual = v.cast()?;
    match on {
        Some(s) => {
            go(&v, h!("Offset.X"), None, x, Some(s), Duration::ZERO)?;
            go(&v, h!("Offset.Y"), None, y, Some(s), Duration::ZERO)
        }
        None => {
            v.SetOffset(v3(x, y))?;
            put(&v, h!("Offset.X"), x)?;
            put(&v, h!("Offset.Y"), y)
        }
    }
}

/// Let a visual go on up or down as fast as it was pushed, in pixels per second.
pub fn push(v: &impl Interface, y: f32, speed: f32, s: Spring) -> Result<()> {
    let v: CompositionObject = v.cast()?;
    let a = v.Compositor()?.CreateSpringScalarAnimation()?;
    a.SetDampingRatio(s.zeta)?;
    a.SetPeriod(span(s.period()))?;
    a.SetInitialVelocity(speed)?;
    a.SetFinalValue(&single(y)?)?;
    swing(&v, h!("Offset.Y"), &a, s, y, Duration::ZERO)
}

/// A rounded outline or highlight that glides from place to place.
pub struct Frame {
    pub visual: ShapeVisual,
    geo: CompositionRoundedRectangleGeometry,
    shape: CompositionSpriteShape,
    line: f32,
    /// Where it stands, and until when it can be seen if it is on its way out.
    at: Cell<Option<(Rect, Option<Instant>)>>,
    /// Holds its place while a lens decides how much larger it is drawn.
    base: Option<CompositionPropertySet>,
}
const PLACE: [&HSTRING; 4] = [h!("Offset.X"), h!("Offset.Y"), h!("Size.X"), h!("Size.Y")];
const BASE: [&HSTRING; 4] = [h!("x"), h!("y"), h!("w"), h!("h")];
const ROUND: &HSTRING = h!("q");

impl Frame {
    /// `line`: thickness of the outline; 0 for a filled highlight.
    pub fn new(gfx: &Gfx, area: (f32, f32), line: f32, col: Color) -> Result<Frame> {
        let c = &gfx.compositor;
        let visual = c.CreateShapeVisual()?;
        visual.SetSize(v2(area.0, area.1))?;
        visual.SetOpacity(0.0)?;
        let geo = c.CreateRoundedRectangleGeometry()?;
        let shape = c.CreateSpriteShapeWithGeometry(&geo)?;
        if line > 0.0 {
            shape.SetStrokeThickness(line)?;
        }
        visual.Shapes()?.Append(&shape)?;
        let f = Frame { visual, geo, shape, line, at: Cell::new(None), base: None };
        f.color(gfx, col)?;
        Ok(f)
    }
    /// From now on it grows and moves with what is in it, `pad` away from that on every side. It may get `room`
    /// larger than its area. `down`: see `Lens::attach`.
    pub fn magnified(mut self, lens: &Lens, by: Growth, pad: f32, room: f32, down: bool) -> Result<Frame> {
        let c = self.visual.Compositor()?;
        let base = c.CreatePropertySet()?;
        for n in BASE {
            base.InsertScalar(n, 0.0)?;
        }
        base.InsertScalar(ROUND, 0.0)?;
        let area = self.visual.Size()?;
        self.visual.SetOffset(v3(-room, -room))?;
        self.visual.SetSize(v2(area.X + room * 2.0, area.Y + room * 2.0))?;
        let (more, (dx, dy)) = (by.at(if down { "(g.y + g.h / 2)" } else { "(g.x + g.w / 2)" }), by.shift);
        for (name, e) in [
            (h!("Offset"), format!("Vector2(g.x + {room} + l.k * {dx} - (g.w - {pad} * 2) * {more} / 2, g.y + {room} + l.k * {dy} - (g.h - {pad} * 2) * {more} / 2)")),
            (h!("Size"), format!("Vector2(g.w + (g.w - {pad} * 2) * {more}, g.h + (g.h - {pad} * 2) * {more})")),
            // As round as it is meant to be when it is large, and a circle as long as it is too small for that.
            (h!("CornerRadius"), format!("Vector2(1, 1) * Min(g.q, Min(g.w + (g.w - {pad} * 2) * {more}, g.h + (g.h - {pad} * 2) * {more}) / 2)")),
        ] {
            let e = c.CreateExpressionAnimationWithExpression(&HSTRING::from(e))?;
            e.SetReferenceParameter(h!("g"), &base)?;
            lens.bind(&e)?;
            self.geo.StartAnimation(name, &e)?;
        }
        self.base = Some(base);
        Ok(self)
    }
    pub fn color(&self, gfx: &Gfx, col: Color) -> Result<()> {
        let b = gfx.compositor.CreateColorBrushWithColor(ui_color(col))?;
        if self.line > 0.0 {
            self.shape.SetStrokeBrush(&b)
        } else {
            self.shape.SetFillBrush(&b)
        }
    }
    pub fn at(&self) -> Option<Rect> {
        self.at.get().filter(|a| a.1.is_none()).map(|a| a.0)
    }
    /// The same, or where it is just fading.
    pub fn seen(&self) -> Option<Rect> {
        self.at.get().filter(|a| a.1.is_none_or(|end| Instant::now() < end)).map(|a| a.0)
    }
    /// Glides when it can be seen, otherwise appears in place.
    pub fn go(&self, r: Rect, radius: f32, on: Option<Spring>, time: Duration) -> Result<()> {
        let (was, shown) = (self.seen(), self.at().is_some());
        self.at.set(Some((r, None)));
        if !shown {
            fade(&self.visual, None, 1.0, time, Duration::ZERO)?;
        }
        if was == Some(r) {
            return Ok(());
        }
        let i = self.line / 2.0;
        let a = r.inset(i, i);
        let q = (radius - i).max(0.0).min(a.w / 2.0).min(a.h / 2.0);
        match &self.base {
            Some(b) => b.InsertScalar(ROUND, radius)?,
            None => self.geo.SetCornerRadius(v2(q, q))?,
        }
        match on.filter(|_| was.is_some()) {
            Some(k) => self.shape_to(a, k)?,
            None => {
                if self.base.is_none() {
                    self.geo.SetOffset(v2(a.x, a.y))?;
                    self.geo.SetSize(v2(a.w, a.h))?;
                }
                let (o, parts) = self.parts(a)?;
                parts.into_iter().try_for_each(|(n, v)| put(&o, n, v))?;
            }
        }
        Ok(())
    }
    /// Put it where it was sent, for the reason `Glass::settle` gives.
    pub fn settle(&self) -> Result<()> {
        let (Some(r), i) = (self.at(), self.line / 2.0) else { return Ok(()) };
        let (o, parts) = self.parts(r.inset(i, i))?;
        parts.into_iter().try_for_each(|(n, v)| put(&o, n, v))
    }
    fn shape_to(&self, a: Rect, on: Spring) -> Result<()> {
        let (o, parts) = self.parts(a)?;
        parts.into_iter().try_for_each(|(n, v)| go(&o, n, None, v, Some(on), Duration::ZERO))
    }
    /// What holds the four numbers of its place, and their names there.
    fn parts(&self, a: Rect) -> Result<(CompositionObject, [(&'static HSTRING, f32); 4])> {
        let (o, n) = match &self.base {
            Some(b) => (b.cast()?, BASE),
            None => (self.geo.cast()?, PLACE),
        };
        Ok((o, [(n[0], a.x), (n[1], a.y), (n[2], a.w), (n[3], a.h)]))
    }
    /// Draw in by `by` under a finger, and out again with 0.
    pub fn squeeze(&self, by: f32, on: Option<Spring>) -> Result<()> {
        let i = self.line / 2.0 + by;
        match (self.at(), on) {
            (Some(r), Some(s)) => self.shape_to(r.inset(i, i), s),
            _ => Ok(()),
        }
    }
    pub fn hide(&self, time: Duration) -> Result<()> {
        self.hide_after(time, Duration::ZERO)
    }
    /// Wait a little before it fades: on the way over the gap to the next place it should not blink.
    pub fn hide_after(&self, time: Duration, wait: Duration) -> Result<()> {
        let Some((r, end)) = self.at.get() else { return Ok(()) };
        let gone = Instant::now() + wait + time;
        if end.is_some_and(|t| t <= gone) {
            return Ok(());
        }
        self.at.set(Some((r, Some(gone))));
        fade(&self.visual, None, 0.0, time, wait)
    }
}

/// Bars that dance to the music.
pub struct Wave {
    pub visual: ShapeVisual,
    props: CompositionPropertySet,
    shapes: Vec<CompositionSpriteShape>,
}
const BAR: [&HSTRING; 5] = [h!("a"), h!("b"), h!("c"), h!("d"), h!("e")];

impl Wave {
    pub fn new(gfx: &Gfx, r: Rect, col: Color) -> Result<Wave> {
        let c = &gfx.compositor;
        let visual = c.CreateShapeVisual()?;
        visual.SetSize(v2(r.w, r.h))?;
        visual.SetOffset(v3(r.x, r.y))?;
        let props = c.CreatePropertySet()?;
        let step = r.w / BAR.len() as f32;
        let w = (step * 0.62).round().max(2.0);
        let mut shapes = vec![];
        for (i, n) in BAR.iter().enumerate() {
            props.InsertScalar(n, 0.0)?;
            let geo = c.CreateRoundedRectangleGeometry()?;
            geo.SetCornerRadius(v2(w / 2.0, w / 2.0))?;
            let x = (i as f32 * step + (step - w) / 2.0).round();
            let tall = format!("({w} + ({} - {w}) * p.{n})", r.h);
            for (name, e) in [(h!("Size"), format!("Vector2({w}, {tall})")), (h!("Offset"), format!("Vector2({x}, ({} - {tall}) / 2)", r.h))] {
                let e = c.CreateExpressionAnimationWithExpression(&HSTRING::from(e))?;
                e.SetReferenceParameter(h!("p"), &props)?;
                geo.StartAnimation(name, &e)?;
            }
            let s = c.CreateSpriteShapeWithGeometry(&geo)?;
            visual.Shapes()?.Append(&s)?;
            shapes.push(s);
        }
        let w = Wave { visual, props, shapes };
        w.color(gfx, col)?;
        Ok(w)
    }
    pub fn color(&self, gfx: &Gfx, col: Color) -> Result<()> {
        let b = gfx.compositor.CreateColorBrushWithColor(ui_color(col))?;
        self.shapes.iter().try_for_each(|s| s.SetFillBrush(&b))
    }
    /// Loudness of each bar, 0–1; it is reached in `time`.
    pub fn set(&self, levels: &[f32; 5], time: Duration) -> Result<()> {
        let c = self.props.Compositor()?;
        for (n, v) in BAR.iter().zip(levels) {
            let a = c.CreateScalarKeyFrameAnimation()?;
            a.InsertKeyFrameWithEasingFunction(1.0, v.clamp(0.0, 1.0), &c.CreateLinearEasingFunction()?)?;
            a.SetDuration(span(time))?;
            self.props.StartAnimation(n, &a)?;
        }
        Ok(())
    }
}

/// A line that fills from the left and glides on to how far something is.
pub struct Run {
    pub visual: ShapeVisual,
    props: CompositionPropertySet,
}
impl Run {
    /// `done`: how much of it is filled, 0–1.
    pub fn new(gfx: &Gfx, r: Rect, col: Color, done: f32) -> Result<Run> {
        let c = &gfx.compositor;
        let visual = c.CreateShapeVisual()?;
        visual.SetSize(v2(r.w, r.h))?;
        visual.SetOffset(v3(r.x, r.y))?;
        let props = c.CreatePropertySet()?;
        props.InsertScalar(h!("done"), done.clamp(0.0, 1.0))?;
        let geo = c.CreateRoundedRectangleGeometry()?;
        geo.SetCornerRadius(v2(r.h / 2.0, r.h / 2.0))?;
        let e = c.CreateExpressionAnimationWithExpression(&HSTRING::from(format!("Vector2(Max({} * p.done, {}), {})", r.w, r.h, r.h)))?;
        e.SetReferenceParameter(h!("p"), &props)?;
        geo.StartAnimation(h!("Size"), &e)?;
        let s = c.CreateSpriteShapeWithGeometry(&geo)?;
        s.SetFillBrush(&c.CreateColorBrushWithColor(ui_color(col))?)?;
        visual.Shapes()?.Append(&s)?;
        Ok(Run { visual, props })
    }
    /// Be there in `time`, from wherever it is.
    pub fn to(&self, done: f32, time: Duration) -> Result<()> {
        let c = self.props.Compositor()?;
        let a = c.CreateScalarKeyFrameAnimation()?;
        a.InsertKeyFrameWithEasingFunction(1.0, done.clamp(0.0, 1.0), &c.CreateLinearEasingFunction()?)?;
        a.SetDuration(span(time.max(Duration::from_millis(1))))?;
        self.props.StartAnimation(h!("done"), &a)
    }
}

/// A line of text too long for its place, passing by with soft edges.
pub struct Marquee {
    pub visual: SpriteVisual,
    text: Layer,
    _mask: Layer,
}
impl Marquee {
    /// Stay where it has got to.
    pub fn stop(&self) -> Result<()> {
        self.text.brush().StopAnimation(h!("Offset.X"))
    }
    /// `rtl`: the text is read from right to left, so it begins there and passes the other way.
    pub fn new(gfx: &Rc<Gfx>, r: Rect, scale: f32, text: &str, style: TextStyle, rtl: bool) -> Result<Marquee> {
        let c = &gfx.compositor;
        // The edge where it begins lies before the text, so its first letter is whole at rest.
        const SOFT: f32 = 8.0;
        let r = rect(if rtl { r.x } else { r.x - SOFT * scale }, r.y, r.w + SOFT * scale, r.h);
        let one = gfx.shared.measure(text, style.size, style.weight, None).0.ceil() + 36.0;
        let (w, h) = (r.w / scale, r.h / scale);
        let line = gfx.layer()?;
        line.paint(one + w, h, scale, |p| {
            p.mirror(rtl);
            p.text(text, rect(SOFT, 0.0, one, h), style);
            p.text(text, rect(SOFT + one, 0.0, one, h), style);
        })?;
        let mask = gfx.layer()?;
        mask.paint(w, h, scale, |p| {
            let white = Color::WHITE;
            p.mirror(rtl);
            p.fill_gradient(p.area(), 0.0, &[(0.0, white.alpha(0.0)), (SOFT / w, white), (0.9, white), (1.0, white.alpha(0.0))], true)
        })?;
        let b = c.CreateMaskBrush()?;
        b.SetSource(line.brush())?;
        b.SetMask(mask.brush())?;
        let visual = c.CreateSpriteVisual()?;
        visual.SetSize(v2(r.w, r.h))?;
        visual.SetOffset(v3(r.x, r.y))?;
        visual.SetBrush(&b)?;
        // Rest, pass by, rest again.
        let a = c.CreateScalarKeyFrameAnimation()?;
        let linear = c.CreateLinearEasingFunction()?;
        let (rest, go) = (3.0, one / 32.0);
        let away = -(one * scale).round();
        let (from, to) = if rtl { (away, 0.0) } else { (0.0, away) };
        a.InsertKeyFrame(0.0, from)?;
        a.InsertKeyFrame(rest / (rest + go), from)?;
        a.InsertKeyFrameWithEasingFunction(1.0, to, &linear)?;
        a.SetDuration(span(Duration::from_secs_f32(rest + go)))?;
        a.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
        line.brush().StartAnimation(h!("Offset.X"), &a)?;
        Ok(Marquee { visual, text: line, _mask: mask })
    }
}

/// One line of text that gives way to the next: the old one rises and fades while the new one comes up into its place.
pub struct Verse {
    pub visual: ContainerVisual,
    line: Option<Layer>,
    /// The one on its way out, kept until the next takes its turn.
    gone: Option<Layer>,
}
impl Verse {
    pub fn new(gfx: &Gfx, r: Rect) -> Result<Verse> {
        let c = &gfx.compositor;
        let visual = c.CreateContainerVisual()?;
        visual.SetSize(v2(r.w, r.h))?;
        visual.SetOffset(v3(r.x, r.y))?;
        visual.SetClip(&c.CreateInsetClip()?)?;
        Ok(Verse { visual, line: None, gone: None })
    }
    /// `on` and `time` are the way it moves and fades; without a spring the text is simply replaced. `rtl`: as `Painter::mirror`.
    #[allow(clippy::too_many_arguments)]
    pub fn show(&mut self, gfx: &Rc<Gfx>, scale: f32, text: &str, style: TextStyle, rtl: bool, on: Option<Spring>, time: Duration) -> Result<()> {
        let size = self.visual.Size()?;
        let kids = self.visual.Children()?;
        let new = gfx.layer()?;
        new.paint(size.X / scale, size.Y / scale, scale, |p| {
            p.mirror(rtl);
            p.text(text, p.area(), style)
        })?;
        if let Some(old) = self.gone.take() {
            kids.Remove(&old.visual)?;
        }
        let far = (size.Y * 0.7).round();
        let moves = on.filter(|_| self.line.is_some());
        if let Some(old) = self.line.take() {
            if moves.is_some() {
                go(&old.visual, h!("Offset.Y"), None, -far, moves, Duration::ZERO)?;
                fade(&old.visual, None, 0.0, time, Duration::ZERO)?;
                self.gone = Some(old);
            } else {
                kids.Remove(&old.visual)?;
            }
        }
        kids.InsertAtTop(&new.visual)?;
        if moves.is_some() {
            go(&new.visual, h!("Offset.Y"), Some(far), 0.0, moves, Duration::ZERO)?;
            fade(&new.visual, Some(0.0), 1.0, time, Duration::ZERO)?;
        }
        self.line = Some(new);
        Ok(())
    }
}

/// Let a strip of scrolled content fade out at the edges of its view instead of being cut off.
/// `scroller` moves the strips, `y` is the strip's place on it, `view` and `total` are heights.
pub fn soft_edges(gfx: &Gfx, strip: &Layer, scroller: &Visual, y: f32, view: f32, total: f32, soft: f32) -> Result<()> {
    let c = &gfx.compositor;
    let g = c.CreateLinearGradientBrush()?;
    g.SetMappingMode(CompositionMappingMode::Absolute)?;
    g.SetStartPoint(v2(0.0, 0.0))?;
    g.SetEndPoint(v2(0.0, view))?;
    let expr = |e: String| -> Result<ExpressionAnimation> {
        let e = c.CreateExpressionAnimationWithExpression(&HSTRING::from(e))?;
        e.SetReferenceParameter(h!("s"), scroller)?;
        Ok(e)
    };
    // Nothing fades at an end that has been reached.
    let top = format!("Clamp(-s.Offset.Y, 0, {soft}) / {view}");
    let bottom = format!("1 - Clamp({total} - {view} + s.Offset.Y, 0, {soft}) / {view}");
    for (a, at) in [(0.0, None), (1.0, Some(top)), (1.0, Some(bottom)), (0.0, None)] {
        let last = g.ColorStops()?.Size()? == 3;
        let s = c.CreateColorGradientStopWithOffsetAndColor(last as u8 as f32, ui_color(Color::WHITE.alpha(a)))?;
        if let Some(e) = at {
            s.StartAnimation(h!("Offset"), &expr(e)?)?;
        }
        g.ColorStops()?.Append(&s)?;
    }
    g.StartAnimation(h!("Offset"), &expr(format!("Vector2(0, -s.Offset.Y - {y})"))?)?;
    let b = c.CreateMaskBrush()?;
    b.SetSource(strip.brush())?;
    b.SetMask(&g)?;
    strip.visual.SetBrush(&b)
}

/// The blinking line in a text field.
pub struct Caret {
    pub visual: SpriteVisual,
}
impl Caret {
    pub fn new(gfx: &Gfx, col: Color) -> Result<Caret> {
        let visual = gfx.compositor.CreateSpriteVisual()?;
        visual.SetBrush(&gfx.compositor.CreateColorBrushWithColor(ui_color(col))?)?;
        Ok(Caret { visual })
    }
    /// Every move starts the blink over, so it is always visible while typing.
    pub fn place(&self, r: Rect) -> Result<()> {
        self.visual.SetOffset(v3(r.x.round(), r.y.round()))?;
        self.visual.SetSize(v2(r.w.max(1.0).round(), r.h.round()))?;
        let c = self.visual.Compositor()?;
        let a = c.CreateScalarKeyFrameAnimation()?;
        let step = c.CreateStepEasingFunctionWithStepCount(1)?;
        a.InsertKeyFrame(0.0, 1.0)?;
        a.InsertKeyFrameWithEasingFunction(0.5, 0.0, &step)?;
        a.InsertKeyFrameWithEasingFunction(1.0, 1.0, &step)?;
        a.SetDuration(span(Duration::from_millis(1060)))?;
        a.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
        self.visual.StartAnimation(h!("Opacity"), &a)
    }
}

/// What a lens does to things. Sizes are physical pixels.
#[derive(Clone, Copy, Debug)]
pub struct Growth {
    /// So much of their size is added to all of them,
    pub all: f32,
    /// and so much to the one right under the pointer.
    pub more: f32,
    /// How far from the pointer that begins.
    pub reach: f32,
    /// Where they go meanwhile.
    pub shift: (f32, f32),
}
/// Growth falls off from a round top, so that nothing jerks when the pointer passes a middle, and fades out
/// slowly. This part of the reach is round.
const SOFT: f32 = 1.0 / 16.0;
impl Growth {
    /// The same as the formula, for something `far` from the pointer.
    pub fn of(&self, far: f32) -> f32 {
        let soft = self.reach * SOFT;
        let near = (1.0 - (far.hypot(soft) - soft) / self.reach).max(0.0);
        self.all + self.more * near * near
    }
    /// What is added to something with its middle at `x`, as a formula in which `l` is the lens.
    fn at(&self, x: &str) -> String {
        let Growth { all, more, reach, .. } = self;
        let soft = reach * SOFT;
        format!("(l.k * ({all} + {more} * Square(Max(0, 1 - (Sqrt(Square({x} - l.x) + {soft} * {soft}) - {soft}) / {reach}))))")
    }
}

/// While the pointer is over a bar its icons grow, and those near it a little more. One per bar.
pub struct Lens {
    pub props: CompositionPropertySet,
}
impl Lens {
    pub fn new(gfx: &Gfx) -> Result<Lens> {
        let props = gfx.compositor.CreatePropertySet()?;
        props.InsertScalar(h!("x"), 0.0)?;
        props.InsertScalar(h!("k"), 0.0)?;
        Ok(Lens { props })
    }
    /// Let a visual grow around its centre point. Where it is counts in the coordinates of the lens. `down`: the
    /// icons stand below each other, and the place of the lens is a height.
    pub fn attach(&self, v: &Visual, by: Growth, down: bool) -> Result<()> {
        let d = if down { 'Y' } else { 'X' };
        let more = by.at(&format!("(this.Target.Offset.{d} + this.Target.Size.{d} / 2)"));
        let e = v.Compositor()?.CreateExpressionAnimationWithExpression(&HSTRING::from(format!("Vector3(1 + {more}, 1 + {more}, 1)")))?;
        self.bind(&e)?;
        v.StartAnimation(h!("Scale"), &e)
    }
    /// Let a visual move by so much while the lens is at work.
    pub fn shift(&self, v: &Visual, (x, y): (f32, f32)) -> Result<()> {
        let e = v.Compositor()?.CreateExpressionAnimationWithExpression(&HSTRING::from(format!("Vector3(l.k * {x}, l.k * {y}, 0)")))?;
        self.bind(&e)?;
        v.StartAnimation(h!("Offset"), &e)
    }
    /// Let `l` in a formula be this lens.
    pub(crate) fn bind(&self, e: &ExpressionAnimation) -> Result<()> {
        e.SetReferenceParameter(h!("l"), &self.props)
    }
    pub fn follow(&self, x: f32) -> Result<()> {
        self.props.InsertScalar(h!("x"), x)
    }
    /// 1 while the pointer is over the bar, 0 otherwise.
    pub fn strength(&self, k: f32, on: Option<Spring>) -> Result<()> {
        go(&self.props, h!("k"), None, k, on, Duration::ZERO)
    }
}
