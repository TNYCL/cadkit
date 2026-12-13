//! Sufficient conditions for the entire continuous deformation from arcs to grid edges.

use std::cmp::Ordering;

use super::interval::{Interval, Point};
use super::span::Piece;
use super::{Bounds2, Budget, Crossing, EdgeId, Error, MAX_CROSSINGS, Point2, Result, get};

pub(crate) struct Edge {
    pub id: EdgeId,
    arc: Piece,
    target: [Point2; 2],
    bounds: Point,
    pub error: f64,
}

impl Edge {
    pub fn new(id: EdgeId, arc: Piece, target: [Point2; 2], max_error: f64) -> Result<Self> {
        let [a, b] = target.map(Point::from);
        let error = arc
            .checked_error(target, max_error)?
            .ok_or(Error::Deviation(id))?;
        let bounds = arc.points.iter().copied().fold(a.hull(b), Point::hull);
        Ok(Self {
            id,
            arc,
            target,
            bounds,
            error,
        })
    }

    fn direction(&self) -> Point {
        let [a, b] = self.target.map(Point::from);
        b - a
    }

    fn directions(&self) -> impl Iterator<Item = Point> + '_ {
        self.arc
            .directions()
            .chain(std::iter::once(self.direction()))
    }

    fn projections(&self, origin: Point, axis: Point) -> Result<[Interval; 2]> {
        let [a, b] = self.target.map(Point::from);
        let source = self
            .arc
            .points
            .iter()
            .map(|&p| (p - origin).dot(axis))
            .reduce(Interval::hull)
            .ok_or(Error::Numeric)?;
        let target = (a - origin).dot(axis).hull((b - origin).dot(axis));
        Ok([source, target])
    }

    fn straddles(&self, other: &Self) -> Result<bool> {
        let [a, b] = self.target.map(Point::from);
        let [u, v] = self.arc.endpoints()?;
        let axis = other.direction().normal();
        let [source, target] = other.projections(a, axis)?;
        let side = target.sign();
        Ok(side != 0
            && (target - (b - a).dot(axis)).sign() == -side
            && (source - (u - a).dot(axis)).sign() == side
            && (source - (v - a).dot(axis)).sign() == -side)
    }

    fn separated(&self, other: &Self) -> Result<bool> {
        let [origin, _] = self.target.map(Point::from);
        // Ortak ayırma ekseni üzerindeki işaret hareketin iki ucunda da aynı olmalı.
        for d in self.directions().chain(other.directions()) {
            for axis in [d.normal(), d] {
                let [u, a] = self.projections(origin, axis)?;
                let [v, b] = other.projections(origin, axis)?;
                let sign = (u - v).sign();
                if sign != 0 && (a - b).sign() == sign {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    // Tüm hareket boyunca kesişim, hedef kirişlerin hata paylarıyla genişletilmiş şeritlerinde kalır.
    fn crossing_range(&self, other: &Self) -> Result<Interval> {
        let [a, _] = self.target.map(Point::from);
        let [b, _] = other.target.map(Point::from);
        let axis = other.direction();
        let denom = self.direction().cross(axis);
        let sign = Interval::exact(f64::from(denom.sign()));
        let radius = (self.error + other.error).next_up();
        let slack = Interval {
            lo: -radius,
            hi: radius,
        } * Interval::exact(axis.bound());
        let strip = ((b - a).cross(axis) * sign + slack).positive_div(denom * sign)?;
        let d = self.direction();
        let [u, v] = other.projections(a, d)?;
        let offset = Interval {
            lo: -self.error,
            hi: self.error,
        } * Interval::exact(d.bound());
        let extent = (u.hull(v) + offset).positive_div(d.dot(d))?;
        let range = Interval {
            lo: strip.lo.max(extent.lo).max(0.),
            hi: strip.hi.min(extent.hi).min(1.),
        };
        range.finite().then_some(range).ok_or(Error::Numeric)
    }

    fn location(&self, t: Interval) -> Point {
        let [a, _] = self.target.map(Point::from);
        let d = self.direction();
        let slack = Interval {
            lo: -self.error,
            hi: self.error,
        };
        Point {
            x: a.x + d.x * t + slack,
            y: a.y + d.y * t + slack,
        }
    }
}

fn separate_at_joint(a: &Edge, i: usize, b: &Edge, j: usize) -> bool {
    let outward = |edge: &Edge, index| {
        let d = edge.direction().mid();
        let length = (d.x * d.x + d.y * d.y).sqrt();
        let divisor = if index == 0 { length } else { -length };
        Point2::new(d.x / divisor, d.y / divisor)
    };
    let axis = Point::from(outward(a, i)) - Point::from(outward(b, j));
    a.directions()
        .all(|d| d.dot(axis).sign() == if i == 0 { 1 } else { -1 })
        && b.directions()
            .all(|d| d.dot(axis).sign() == if j == 0 { -1 } else { 1 })
}

fn relation(a: &Edge, b: &Edge) -> Result<Option<i8>> {
    let unresolved = Error::Unresolved(a.id, b.id);
    for (i, &u) in a.arc.anchors.iter().enumerate() {
        for (j, &v) in b.arc.anchors.iter().enumerate() {
            let adjacent = a.id.path == b.id.path && a.id.edge + 1 == b.id.edge && i == 1 && j == 0;
            if adjacent || (u.is_some() && u == v) {
                if get(&a.target, i)? != get(&b.target, j)? || !separate_at_joint(a, i, b, j) {
                    return Err(unresolved);
                }
                return Ok(None);
            }
        }
    }
    if a.separated(b)? {
        return Ok(None);
    }
    let orientation = a.direction().cross(b.direction()).sign();
    if orientation == 0
        || !a.straddles(b)?
        || !b.straddles(a)?
        || !a
            .directions()
            .all(|d| b.directions().all(|e| d.cross(e).sign() == orientation))
    {
        return Err(unresolved);
    }
    Ok(Some(orientation))
}

struct Event {
    edge: EdgeId,
    partner: EdgeId,
    range: Interval,
}

fn sweep_cost(edges: &[Edge], axis: fn(Point) -> Interval) -> usize {
    let mut starts: Vec<_> = edges.iter().map(|edge| axis(edge.bounds).lo).collect();
    starts.sort_unstable_by(f64::total_cmp);
    edges
        .iter()
        .map(|edge| {
            let extent = axis(edge.bounds);
            starts.partition_point(|x| *x <= extent.hi) - starts.partition_point(|x| *x < extent.lo)
        })
        .sum()
}

pub(crate) fn check(edges: &[Edge], budget: &mut Budget) -> Result<Vec<Crossing>> {
    let x = |p: Point| p.x;
    let y = |p: Point| p.y;
    let vertical = sweep_cost(edges, y) < sweep_cost(edges, x);
    let mut order: Vec<_> = edges
        .iter()
        .map(|e| {
            let (u, v) = (e.bounds.x, e.bounds.y);
            if vertical { (v, u, e) } else { (u, v, e) }
        })
        .collect();
    order.sort_unstable_by(|(a, _, u), (b, _, v)| a.lo.total_cmp(&b.lo).then(u.id.cmp(&v.id)));
    let mut crossings = Vec::new();
    let mut events = Vec::new();
    for (index, &(u, v, left)) in order.iter().enumerate() {
        for &(s, t, right) in order.iter().skip(index + 1) {
            if s.lo > u.hi {
                break;
            }
            budget.spend(1)?;
            if t.lo > v.hi || v.lo > t.hi {
                continue;
            }
            let (a, b) = if left.id < right.id {
                (left, right)
            } else {
                (right, left)
            };
            if let Some(orientation) = relation(a, b)? {
                if crossings.len() >= MAX_CROSSINGS {
                    return Err(Error::Limit("crossings"));
                }
                let u = a.crossing_range(b)?;
                let v = b.crossing_range(a)?;
                let p = a.location(u);
                let q = b.location(v);
                let min = Point2::new(p.x.lo.max(q.x.lo), p.y.lo.max(q.y.lo));
                let max = Point2::new(p.x.hi.min(q.x.hi), p.y.hi.min(q.y.hi));
                let shift_bound = (Point::from(max) - Point::from(min)).bound();
                if min.x > max.x || min.y > max.y || !shift_bound.is_finite() {
                    return Err(Error::Numeric);
                }
                crossings.push(Crossing {
                    first: a.id,
                    second: b.id,
                    orientation,
                    enclosure: Bounds2 { min, max },
                    shift_bound,
                });
                for (edge, partner, range) in [(a, b, u), (b, a, v)] {
                    events.push(Event {
                        edge: edge.id,
                        partner: partner.id,
                        range,
                    });
                }
            }
        }
    }
    events.sort_unstable_by(|a, b| match a.edge.cmp(&b.edge) {
        Ordering::Equal => a.range.lo.total_cmp(&b.range.lo),
        order => order,
    });
    for (prev, next) in events.iter().zip(events.iter().skip(1)) {
        if prev.edge == next.edge && prev.range.hi >= next.range.lo {
            return Err(Error::Unresolved(prev.partner, next.partner));
        }
    }
    crossings.sort_unstable_by_key(|c| (c.first, c.second));
    Ok(crossings)
}
