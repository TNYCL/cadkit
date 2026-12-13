//! Exact replay of candidate placements in binary64.

use robust::{Coord, orient2d};
use serde::Serialize;

use crate::{Error, Point2, Result};

/// A proper planar rotation followed by translation, optionally reversing traversal.
/// Coordinates are computed as `(c*x - s*y + tx, s*x + c*y + ty)` in binary64.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Placement {
    /// Cosine of the counterclockwise angle.
    pub cos: f64,
    /// Sine of the counterclockwise angle.
    pub sin: f64,
    /// Offset in drawing units, applied after rotation.
    pub translation: Point2,
    /// Traverse the source from end to start.
    pub reversed: bool,
}

impl Placement {
    fn new(cos: f64, sin: f64, reversed: bool) -> Self {
        Self {
            cos,
            sin,
            translation: Point2::new(0., 0.),
            reversed,
        }
    }

    pub(crate) fn apply(self, p: Point2) -> Point2 {
        Point2::new(
            self.cos * p.x - self.sin * p.y + self.translation.x,
            self.sin * p.x + self.cos * p.y + self.translation.y,
        )
    }

    pub(crate) fn placed(self, points: &[Point2]) -> Vec<Point2> {
        let mut out: Vec<_> = points.iter().map(|&p| self.apply(p)).collect();
        if self.reversed {
            out.reverse();
        }
        out
    }

    pub(crate) fn unchanged(self) -> bool {
        self == Self::new(1., 0., false)
    }
}

fn redundant(a: Point2, b: Point2, c: Point2) -> bool {
    // Yön testi için uç üslerde taşma veya sıfıra yuvarlanma riski alma.
    let safe = |v: f64| v == 0. || (1e-60..=1e60).contains(&v.abs());
    let between = |x: f64, y: f64, z: f64| x.min(z) <= y && y <= x.max(z);
    let xy = |p: Point2| Coord { x: p.x, y: p.y };
    between(a.x, b.x, c.x)
        && between(a.y, b.y, c.y)
        && [a.x, a.y, b.x, b.y, c.x, c.y].into_iter().all(safe)
        && orient2d(xy(a), xy(b), xy(c)) == 0.
}

/// Remove only strictly redundant, forward collinear vertices. Backtracking is retained.
pub(crate) fn trace(points: &[Point2]) -> Vec<Point2> {
    let mut out = Vec::with_capacity(points.len());
    for &p in points {
        while let [.., a, b] = out.as_slice() {
            if !redundant(*a, *b, p) {
                break;
            }
            out.pop();
        }
        out.push(p);
    }
    out
}

pub(crate) struct Budget(usize);

impl Budget {
    pub(crate) fn new() -> Self {
        Self(4_000_000)
    }

    pub(crate) fn spend(&mut self, count: usize) -> Result<()> {
        self.0 = self
            .0
            .checked_sub(count)
            .ok_or(Error::Limit("matching work"))?;
        Ok(())
    }
}

fn translate(
    rotation: Placement,
    before: &[Point2],
    after: &[Point2],
    budget: &mut Budget,
) -> Result<Option<Placement>> {
    // Yuvarlama yüzünden tek bir noktadan çıkarılan öteleme her zaman geri oynatılamaz.
    let pairs = || before.iter().zip(after);
    let mut last = None;
    for (&p, &q) in pairs().take(3).chain(pairs().next_back()) {
        let r = rotation.apply(p);
        let delta = Point2::new(q.x - r.x, q.y - r.y);
        if last == Some(delta) || !delta.x.is_finite() || !delta.y.is_finite() {
            continue;
        }
        last = Some(delta);
        let placement = Placement {
            translation: delta,
            ..rotation
        };
        let mut exact = true;
        for (&u, &v) in pairs() {
            budget.spend(1)?;
            if placement.apply(u) != v {
                exact = false;
                break;
            }
        }
        if exact {
            return Ok(Some(placement));
        }
    }
    Ok(None)
}

fn nearby_angles(angle: f64) -> impl Iterator<Item = f64> {
    let turn = std::f64::consts::TAU.copysign(angle);
    [angle, angle - turn, angle + turn]
        .into_iter()
        .flat_map(|center| {
            let (mut lo, mut hi) = (center, center);
            std::iter::once(center).chain((0..16).flat_map(move |_| {
                lo = lo.next_down();
                hi = hi.next_up();
                [lo, hi]
            }))
        })
}

pub(crate) fn ambiguous(
    m: Placement,
    before: &[Point2],
    after: &[Point2],
    budget: &mut Budget,
) -> Result<bool> {
    // Ötelemenin her sıfırdan farklı bileşeni en az iki köşede görülebilmeli.
    let mut x = 0;
    let mut y = 0;
    if m.translation != Point2::new(0., 0.) {
        let rotation = Placement::new(m.cos, m.sin, false);
        for (&a, &b) in before.iter().zip(after) {
            budget.spend(1)?;
            let p = rotation.apply(a);
            x += usize::from(p.x != b.x);
            y += usize::from(p.y != b.y);
        }
        if (m.translation.x != 0. && x < 2) || (m.translation.y != 0. && y < 2) {
            return Ok(true);
        }
    }
    if before.len() < 3 || m.cos == 0. || m.sin == 0. {
        return Ok(false);
    }
    // Bir komşu açı yalnız tek köşede farklı iz bırakıyorsa, bu fark gerçek bir
    // düzenleme de olabilir. Diğer köşeler bu iki açıklamayı ayırt edemez.
    for theta in nearby_angles(m.sin.atan2(m.cos)) {
        budget.spend(1)?;
        let (sin, cos) = theta.sin_cos();
        let other = Placement { sin, cos, ..m };
        if other == m {
            continue;
        }
        let mut changes = 0;
        for (&a, &b) in before.iter().zip(after) {
            budget.spend(1)?;
            if other.apply(a) != b {
                changes += 1;
                if changes == 2 {
                    break;
                }
            }
        }
        if changes == 1 {
            return Ok(true);
        }
    }
    Ok(false)
}

fn rotated(
    before: &[Point2],
    after: &[Point2],
    reversed: bool,
    budget: &mut Budget,
) -> Result<Option<Placement>> {
    let pairs = || before.iter().zip(after);
    let Some((&p, &q)) = pairs().next() else {
        return Ok(None);
    };
    let Some((&r, &s)) = pairs().max_by(|(u, _), (v, _)| {
        let distance = |a: &Point2| (a.x - p.x).hypot(a.y - p.y);
        distance(u).total_cmp(&distance(v))
    }) else {
        return Ok(None);
    };
    let (x, y) = (r.x - p.x, r.y - p.y);
    let (u, v) = (s.x - q.x, s.y - q.y);
    let (dot, cross) = (x * u + y * v, x * v - y * u);
    let norm = dot.hypot(cross);
    if !norm.is_normal() {
        return Ok(None);
    }
    // Bileşenleri bağımsız yuvarlamak, tek basamaklık bir düzenlemeyi ölçeklemeyle
    // gizleyebilir. Tek bir açı kullan. Eksenlere ayırt edilemeyecek kadar yakın
    // dönüşler için yalnız yukarıdaki tam çeyrek dönüşleri kabul et.
    let angle = cross.atan2(dot);
    if (dot / norm).abs() >= 1. || (cross / norm).abs() >= 1. {
        return Ok(None);
    }
    // Uçlar arasındaki fark, ötelemeden sonra yönün son bitlerini kaybedebilir.
    // Komşu açıların tamamında tek döndürme ve tam ikili koordinat tekrarı şart.
    for theta in nearby_angles(angle) {
        budget.spend(1)?;
        let (sin, cos) = theta.sin_cos();
        if cos.abs() < 1.
            && sin.abs() < 1.
            && let Some(m) = translate(Placement::new(cos, sin, reversed), before, after, budget)?
        {
            return Ok(Some(m));
        }
    }
    Ok(None)
}

/// The inputs have the same vertex count and are already in corresponding order.
pub(crate) fn fit(
    before: &[Point2],
    after: &[Point2],
    reversed: bool,
    anchored: bool,
    budget: &mut Budget,
) -> Result<Option<Placement>> {
    if before.len() != after.len() {
        return Ok(None);
    }
    budget.spend(before.len())?;
    if anchored {
        return Ok((before == after).then(|| Placement::new(1., 0., reversed)));
    }
    // İki ayrı sabit noktayı koruyan tek yön koruyucu rijit dönüşüm özdeşliktir.
    let mut fixed = before.iter().zip(after).filter(|(a, b)| a == b);
    if let Some((p, _)) = fixed.next()
        && fixed.any(|(q, _)| p != q)
    {
        return Ok(None);
    }
    for (cos, sin) in [(1., 0.), (0., 1.), (-1., 0.), (0., -1.)] {
        if let Some(m) = translate(Placement::new(cos, sin, reversed), before, after, budget)? {
            return Ok(Some(m));
        }
    }
    rotated(before, after, reversed, budget)
}
