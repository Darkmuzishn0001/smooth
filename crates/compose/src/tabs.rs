//! The buttons of an island that become the tabs of its panel.
//!
//! At rest each is as wide as what is in it. In a panel the selected one also gets all the room that is left,
//! so there is never a gap between them. Their edges are expressions of the width of the glass, which they
//! therefore fill at every moment, however that moves.
use crate::gfx::Gfx;
use crate::glass::{start, Glass};
use smooth_motion::{Moving, Path};
use smooth_shapes::color::Color;
use std::time::Instant;
use windows::core::*;
use windows::UI::Composition::*;
use windows_numerics::{Vector2, Vector3};

/// The room is shared out in so many parts, about as many as it has pixels: movements are exact to a tenth of a one.
const WHOLE: f32 = 256.0;
/// What still moves may go past where it was heading by so many pixels, when it has to turn round.
const RUN_ON: f32 = 12.0;

pub struct Tabs {
    /// `e1`…: where each ends without any further room. `s0`…: its share of that.
    parts: CompositionPropertySet,
    /// `m0`…: their edges, from the left side of the glass.
    marks: CompositionPropertySet,
    ends: Vec<Moving>,
    shares: Vec<Moving>,
    /// Lies under the selected one.
    pub light: ContainerVisual,
    /// Which one that is, or was last.
    pub at: usize,
    /// Their height with the space around them, and that space, in pixels.
    high: f32,
    edge: f32,
}

impl Tabs {
    pub fn new(gfx: &Gfx, glass: &Glass, n: usize, high: f32, edge: f32, col: Color) -> Result<Tabs> {
        let c = &gfx.compositor;
        let (parts, marks) = (c.CreatePropertySet()?, c.CreatePropertySet()?);
        for i in 0..n {
            parts.InsertScalar(&name('e', i + 1), 0.0)?;
            parts.InsertScalar(&name('s', i), 0.0)?;
        }
        for i in 0..=n {
            marks.InsertScalar(&name('m', i), edge)?;
            let before: String = (0..i).map(|j| format!(" + p.s{j}")).collect();
            let x = match i {
                0 => continue,
                _ if i == n => glass.expr(&HSTRING::from(format!("g.w - {edge}")))?,
                _ => glass.expr(&HSTRING::from(format!("{edge} + p.e{i} + (0{before}) / {WHOLE} * (g.w - {} - p.e{n})", edge * 2.0)))?,
            };
            x.SetReferenceParameter(h!("p"), &parts)?;
            marks.StartAnimation(&name('m', i), &x)?;
        }
        let light = c.CreateContainerVisual()?;
        let t = Tabs { parts, marks, ends: vec![Moving::new(0.0); n], shares: vec![Moving::new(0.0); n], light, at: 0, high, edge };
        let v = c.CreateSpriteVisual()?;
        v.SetBrush(&c.CreateColorBrushWithColor(crate::glass::ui_color(col))?)?;
        v.SetRelativeSizeAdjustment(Vector2 { X: 1.0, Y: 1.0 })?;
        t.light.Children()?.InsertAtTop(&v)?;
        let sum = |f: &dyn Fn(usize) -> String| (0..n).map(|i| format!("p.s{i} / {WHOLE} * ({})", f(i))).collect::<Vec<_>>().join(" + ");
        let (left, wide) = (sum(&|i| format!("m.m{i}")), sum(&|i| format!("m.m{} - m.m{i}", i + 1)));
        t.light.StartAnimation(h!("Offset"), &t.expr(glass, &format!("Vector3(g.px - g.w * g.ax + {left}, g.py - {high} * g.ay, 0)"))?)?;
        t.light.SetClip(&t.shape(glass, &wide)?)?;
        t.light.StartAnimation(h!("Size"), &t.expr(glass, &format!("Vector2(Max({wide}, 0), {high})"))?)?;
        // It is only there while there is a panel.
        glass.show_from(&t.light, high * 1.2, high * 3.0)?;
        Ok(t)
    }
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.ends.len()
    }
    /// A formula in which `g` is the glass, `m` are the edges and `p` is what makes them.
    fn expr(&self, glass: &Glass, e: &str) -> Result<ExpressionAnimation> {
        let x = glass.expr(&HSTRING::from(e))?;
        x.SetReferenceParameter(h!("m"), &self.marks)?;
        x.SetReferenceParameter(h!("p"), &self.parts)?;
        Ok(x)
    }
    /// As a highlight is: round, and `edge` away from the glass.
    fn shape(&self, glass: &Glass, wide: &str) -> Result<CompositionGeometricClip> {
        let c = self.light.Compositor()?;
        let (g, h) = (c.CreateRoundedRectangleGeometry()?, self.high - self.edge * 2.0);
        g.SetOffset(Vector2 { X: 0.0, Y: self.edge })?;
        g.SetCornerRadius(Vector2 { X: h / 2.0, Y: h / 2.0 })?;
        g.StartAnimation(h!("Size"), &self.expr(glass, &format!("Vector2(Max({wide}, 0), {h})"))?)?;
        c.CreateGeometricClipWithGeometry(&g)
    }

    /// `ends`: where each one ends without any further room, in pixels from the first. `at`: the one that gets that.
    pub fn go(&mut self, glass: &Glass, ends: &[f32], at: usize, how: Path) -> Result<()> {
        let (now, c) = (Instant::now(), self.light.Compositor()?);
        let room = glass.shape(now).rect.w - self.edge * 2.0 - self.ends.last().map_or(0.0, |e| e.value(now));
        // Nobody sees who gets the room while there is none.
        let share = if room < 1.0 { Path::Jump } else { how };
        self.at = at;
        let shares = (0..self.shares.len()).map(|i| if i == at { WHOLE } else { 0.0 });
        let all = self.ends.iter_mut().zip(ends.iter().copied()).enumerate().map(|(i, x)| (name('e', i + 1), x, how));
        for (name, (a, to), how) in all.chain(self.shares.iter_mut().zip(shares).enumerate().map(|(i, x)| (name('s', i), x, share))) {
            if a.target() != to || how == Path::Jump && !a.settled(now) {
                a.go(now, to, how, a.turning(now, to, RUN_ON), None);
                start(&c, &self.parts, &name, a, now)?;
            }
        }
        Ok(())
    }

    /// Tie something to tab `i`. `mask`: nothing of it is seen outside.
    pub fn hold(&self, glass: &Glass, v: &ContainerVisual, i: usize, mask: bool) -> Result<()> {
        v.StartAnimation(h!("Offset"), &self.expr(glass, &format!("Vector3(g.px - g.w * g.ax + m.m{i}, g.py - {} * g.ay, 0)", self.high))?)?;
        if mask {
            v.SetClip(&self.shape(glass, &format!("m.m{} - m.m{i}", i + 1))?)?;
        }
        Ok(())
    }
    /// Keep something in the middle of tab `i`: it begins at `x` when that is `wide`.
    pub fn center(&self, glass: &Glass, v: &SpriteVisual, i: usize, wide: f32, x: f32) -> Result<()> {
        v.StartAnimation(h!("Offset.X"), &self.expr(glass, &format!("(m.m{} - m.m{i} - {wide}) / 2 + {x}", i + 1))?)
    }
}

fn name(kind: char, i: usize) -> HSTRING {
    HSTRING::from(format!("{kind}{i}"))
}

/// One face of a tab above the other. Which one shows is a matter of where they are.
pub fn below(v: &SpriteVisual, by: f32) -> Result<()> {
    v.SetOffset(Vector3 { X: 0.0, Y: by, Z: 0.0 })
}
