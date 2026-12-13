//! Extract each nonempty knot interval, then restrict it to a witness subinterval.

use cadkit_geom::GeometryTolerance;

use super::interval::{Interval, Point};
use super::{Curve, Error, MAX_EDGES, MAX_PATHS, NurbsCurve, Point2, Result, SPAN_END, get};

#[derive(Clone, Copy)]
struct Homogeneous {
    xy: Point,
    w: Interval,
}

impl Homogeneous {
    fn new(p: Point2, weight: f64) -> Self {
        let w = Interval::exact(weight);
        Self {
            xy: Point {
                x: Interval::exact(p.x) * w,
                y: Interval::exact(p.y) * w,
            },
            w,
        }
    }

    fn mix(self, rhs: Self, t: Interval) -> Self {
        Self {
            xy: self.xy.mix(rhs.xy, t),
            w: self.w.mix(rhs.w, t),
        }
    }

    fn project(self) -> Result<Point> {
        Ok(Point {
            x: self.xy.x.positive_div(self.w)?,
            y: self.xy.y.positive_div(self.w)?,
        })
    }
}

pub(crate) struct Span {
    controls: Vec<Homogeneous>,
    anchors: [Option<Point2>; 2],
}

#[derive(Clone)]
pub(crate) struct Piece {
    pub points: Vec<Point>,
    weights: Vec<Interval>,
    pub anchors: [Option<Point2>; 2],
}

impl Span {
    fn line(a: Point2, b: Point2) -> Self {
        Self {
            controls: vec![Homogeneous::new(a, 1.), Homogeneous::new(b, 1.)],
            anchors: [Some(a), Some(b)],
        }
    }

    pub fn linear(&self) -> bool {
        self.controls.len() == 2
    }

    pub fn piece(&self, start: u32, end: u32) -> Result<Piece> {
        if start >= end || end > SPAN_END || (self.linear() && (start != 0 || end != SPAN_END)) {
            return Err(Error::Mismatch("span partition"));
        }
        let mut controls = self.controls.clone();
        if start != 0 || end != SPAN_END {
            let param = |tick| Interval::exact(f64::from(tick) / f64::from(SPAN_END));
            let degree = self.controls.len() - 1;
            for (i, control) in controls.iter_mut().enumerate() {
                let mut work = self.controls.clone();
                for r in 1..=degree {
                    let t = if r <= degree - i {
                        param(start)
                    } else {
                        param(end)
                    };
                    reduce(&mut work, t)?;
                }
                *control = *get(&work, 0)?;
            }
        }
        let [first, last] = self.anchors;
        Ok(Piece {
            points: controls
                .iter()
                .map(|c| c.project())
                .collect::<Result<_>>()?,
            weights: controls.iter().map(|c| c.w).collect(),
            anchors: [
                first.filter(|_| start == 0),
                last.filter(|_| end == SPAN_END),
            ],
        })
    }
}

fn reduce(work: &mut Vec<Homogeneous>, t: Interval) -> Result<()> {
    for i in 1..work.len() {
        let value = get(work, i - 1)?.mix(*get(work, i)?, t);
        *work.get_mut(i - 1).ok_or(Error::Numeric)? = value;
    }
    work.pop();
    Ok(())
}

impl Piece {
    pub fn endpoints(&self) -> Result<[Point; 2]> {
        Ok([
            *get(&self.points, 0)?,
            *self.points.last().ok_or(Error::Numeric)?,
        ])
    }

    pub fn directions(&self) -> impl Iterator<Item = Point> + '_ {
        self.points
            .iter()
            .zip(self.points.iter().skip(1))
            .map(|(a, b)| *b - *a)
    }

    pub fn checked_error(&self, target: [Point2; 2], max_error: f64) -> Result<Option<f64>> {
        let [a, b] = target.map(Point::from);
        if (b - a).dot(b - a).sign() != 1 || !self.directions().all(|d| d.dot(b - a).sign() == 1) {
            return Ok(None);
        }
        let error = self.error(target)?;
        Ok((error <= max_error).then_some(error))
    }

    pub fn error(&self, [a, b]: [Point2; 2]) -> Result<f64> {
        let degree = self.points.len() - 1;
        let mut residuals = Vec::with_capacity(self.points.len());
        let mut bound: f64 = 0.;
        for (i, (&p, &w)) in self.points.iter().zip(&self.weights).enumerate() {
            let t = if i == degree {
                Interval::ONE
            } else {
                Interval::exact(i as f64).positive_div(Interval::exact(degree as f64))?
            };
            let offset = p - Point::from(a).mix(b.into(), t);
            if i == 0 || i == degree {
                bound = bound.max(offset.bound());
            }
            residuals.push(Homogeneous {
                xy: Point {
                    x: offset.x * w,
                    y: offset.y * w,
                },
                w,
            });
        }
        // Artık eğrisinin iki yarısının dışbükey zarfları, tek zarfın verdiği sınırı daraltır.
        while degree > 1 && residuals.len() > 1 {
            reduce(&mut residuals, Interval::exact(0.5))?;
            bound = bound.max(get(&residuals, 0)?.project()?.bound());
            if residuals.len() > 1 {
                bound = bound.max(residuals.last().ok_or(Error::Numeric)?.project()?.bound());
            }
        }
        bound.is_finite().then_some(bound).ok_or(Error::Numeric)
    }
}

fn spline_spans(spline: &NurbsCurve) -> Result<Vec<Span>> {
    let p = usize::from(spline.degree);
    let knot = |i| get(&spline.knots, i).copied();
    let control = |i| get(&spline.control_points, i).copied();
    let mut spans = Vec::new();
    for k in p..spline.control_points.len() {
        let (a, b) = (knot(k)?, knot(k + 1)?);
        if a == b {
            continue;
        }
        // Her Bézier kontrolü için de Boor adımlarında soldan p-j, sağdan j düğüm kullanılır.
        let mut controls = Vec::with_capacity(p + 1);
        for j in 0..=p {
            let mut work = (k - p..=k)
                .map(|i| Ok(Homogeneous::new(control(i)?, *get(&spline.weights, i)?)))
                .collect::<Result<Vec<_>>>()?;
            for r in 1..=p {
                let t = if r <= p - j { a } else { b };
                for local in (r..=p).rev() {
                    let i = k - p + local;
                    let (lo, hi) = (knot(i)?, knot(i + p + 1 - r)?);
                    let alpha = if t == lo {
                        Interval::ZERO
                    } else if t == hi {
                        Interval::ONE
                    } else {
                        (Interval::exact(t) - Interval::exact(lo))
                            .positive_div(Interval::exact(hi) - Interval::exact(lo))?
                    };
                    let value = get(&work, local - 1)?.mix(*get(&work, local)?, alpha);
                    *work.get_mut(local).ok_or(Error::Numeric)? = value;
                }
            }
            controls.push(*get(&work, p)?);
        }
        spans.push(Span {
            controls,
            anchors: [
                (knot(k - p + 1)? == a).then_some(control(k - p)?),
                (knot(k + p)? == b).then_some(control(k)?),
            ],
        });
    }
    Ok(spans)
}

pub(crate) fn prepare(curves: &[Curve]) -> Result<Vec<Vec<Span>>> {
    if curves.is_empty() || curves.len() > MAX_PATHS {
        return Err(Error::Limit("paths"));
    }
    let mut remaining = MAX_EDGES;
    let mut paths = Vec::with_capacity(curves.len());
    for (path, curve) in curves.iter().enumerate() {
        let points: &[Point2] = match curve {
            Curve::Line(points) => points,
            Curve::Polyline(points) => points,
            Curve::Spline(spline) => &spline.control_points,
        };
        remaining = remaining
            .checked_sub(points.len())
            .ok_or(Error::Limit("points"))?;
        let invalid = Error::InvalidCurve(path);
        let spans = if let Curve::Spline(spline) = curve {
            spline
                .validate(&GeometryTolerance {
                    linear: f64::from_bits(1),
                    ..GeometryTolerance::default()
                })
                .map_err(|_| invalid)?;
            spline_spans(spline)?
        } else {
            if points.len() < 2 || points.iter().any(|p| p.validate().is_err()) {
                return Err(invalid);
            }
            points
                .iter()
                .zip(points.iter().skip(1))
                .map(|(&a, &b)| {
                    if a == b {
                        Err(Error::InvalidCurve(path))
                    } else {
                        Ok(Span::line(a, b))
                    }
                })
                .collect::<Result<Vec<_>>>()?
        };
        paths.push(spans);
    }
    Ok(paths)
}
