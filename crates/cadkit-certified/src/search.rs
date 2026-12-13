//! Bounded grid search. Candidate generation has no authority to accept a proof.

use super::interval::{Interval, Point};
use super::span::{Piece, Span, prepare};
use super::verify::{excessive_shifts, replay};
use super::{
    Approximation, Budget, Certificate, Curve, EdgeId, Error, MAX_EDGES, Options, PathProof,
    Point2, Result, SPAN_END, VERSION, get, grid_point,
};

#[derive(Clone, Copy)]
enum Rounding {
    Nearest,
    Lower,
    Upper,
}

impl Rounding {
    fn ticks(self, p: Point2, grid: f64) -> [i64; 2] {
        [p.x, p.y].map(|x| {
            let v = x / grid;
            match self {
                Self::Nearest => v.round() as i64,
                Self::Lower => v.floor() as i64,
                Self::Upper => v.ceil() as i64,
            }
        })
    }
}

#[derive(Clone, Copy)]
struct Guide {
    original: [Point; 2],
    snapped: [Point; 2],
}

impl Guide {
    fn overlaps(&self, region: Point) -> bool {
        let [a, b] = self.original;
        let [u, v] = self.snapped;
        let bounds = a.hull(b).hull(u).hull(v);
        region.x.lo <= bounds.x.hi
            && region.x.hi >= bounds.x.lo
            && region.y.lo <= bounds.y.hi
            && region.y.hi >= bounds.y.lo
    }

    fn allows(&self, p: Point, q: Point) -> bool {
        if !self.overlaps(p.hull(q)) {
            return true;
        }
        let [a, b] = self.original;
        let [u, v] = self.snapped;
        let side = (b - a).cross(p - a).sign();
        side != 0 && side == (v - u).cross(q - u).sign()
    }
}

#[derive(Clone, Copy)]
struct Cut {
    span: usize,
    start: u32,
    end: u32,
}

impl Cut {
    fn split(self, ratio: u32) -> Result<[Self; 2]> {
        let width = self.end - self.start;
        let offset = (u64::from(width) * u64::from(ratio) / 32) as u32;
        if offset == 0 || offset >= width {
            return Err(Error::Limit("span resolution"));
        }
        let middle = self.start + offset;
        Ok([
            Self {
                end: middle,
                ..self
            },
            Self {
                start: middle,
                ..self
            },
        ])
    }
}

struct Leaf {
    cut: Cut,
    arc: Piece,
}

struct Plan {
    leaves: Vec<Leaf>,
    rounded: Option<Vec<[i64; 2]>>,
}

fn partition(
    spans: &[Vec<Span>],
    tolerance: f64,
    ratio: u32,
    budget: &mut Budget,
) -> Result<Vec<Plan>> {
    let mut paths = Vec::with_capacity(spans.len());
    let mut count = 0;
    for path in spans {
        let mut leaves = Vec::new();
        for (span, arc) in path.iter().enumerate() {
            let mut stack = vec![Cut {
                span,
                start: 0,
                end: SPAN_END,
            }];
            while let Some(cut) = stack.pop() {
                budget.spend(1)?;
                let piece = arc.piece(cut.start, cut.end)?;
                if !arc.linear() && piece.error(piece.endpoints()?.map(Point::mid))? > tolerance {
                    let [left, right] = cut.split(ratio)?;
                    stack.extend([right, left]);
                } else {
                    count += 1;
                    if count > MAX_EDGES {
                        return Err(Error::Limit("edges"));
                    }
                    leaves.push(Leaf { cut, arc: piece });
                }
            }
        }
        paths.push(Plan {
            leaves,
            rounded: None,
        });
    }
    Ok(paths)
}

struct Candidate {
    ticks: [i64; 2],
    point: Point2,
    cost: f64,
    previous: usize,
}

struct Search {
    grid: f64,
    policy: Options,
    rounding: Rounding,
    guides: Vec<Guide>,
}

impl Search {
    fn new(source: &[Curve], grid: f64, policy: Options, rounding: Rounding) -> Result<Self> {
        let mut guides = Vec::new();
        for curve in source {
            if let Curve::Line(points) = curve {
                let [a, b] = points.map(|p| grid_point(rounding.ticks(p, grid), grid));
                guides.push(Guide {
                    original: points.map(Point::from),
                    snapped: [a?.into(), b?.into()],
                });
            }
        }
        Ok(Self {
            grid,
            policy,
            rounding,
            guides,
        })
    }

    fn nearby(&self, leaves: &[Leaf], budget: &mut Budget) -> Result<Vec<Guide>> {
        if self.guides.is_empty() || leaves.iter().all(|l| l.arc.points.len() == 2) {
            return Ok(Vec::new());
        }
        budget.spend(self.guides.len())?;
        let bounds = leaves
            .iter()
            .flat_map(|l| l.arc.points.iter().copied())
            .reduce(Point::hull)
            .ok_or(Error::Numeric)?;
        let margin = Interval {
            lo: -self.policy.max_error,
            hi: self.policy.max_error,
        };
        let region = Point {
            x: bounds.x + margin,
            y: bounds.y + margin,
        };
        Ok(self
            .guides
            .iter()
            .copied()
            .filter(|g| g.overlaps(region))
            .collect())
    }

    fn candidates(
        &self,
        guides: &[Guide],
        p: Point,
        anchor: Option<Point2>,
        budget: &mut Budget,
    ) -> Result<Vec<Candidate>> {
        let mid = anchor.unwrap_or_else(|| p.mid());
        let mut choices = vec![self.rounding.ticks(mid, self.grid)];
        if anchor.is_none() {
            let [x0, y0] = Rounding::Lower.ticks(mid, self.grid);
            let [x1, y1] = Rounding::Upper.ticks(mid, self.grid);
            for ticks in [[x0, y0], [x0, y1], [x1, y0], [x1, y1]] {
                if !choices.contains(&ticks) {
                    choices.push(ticks);
                }
            }
        }
        let mut layer = Vec::new();
        for ticks in choices {
            let point = grid_point(ticks, self.grid)?;
            let cost = (p - point.into()).bound();
            if cost > self.policy.max_error {
                continue;
            }
            if anchor.is_none() {
                budget.spend(guides.len())?;
                if !guides.iter().all(|g| g.allows(p, point.into())) {
                    continue;
                }
            }
            layer.push(Candidate {
                ticks,
                point,
                cost,
                previous: 0,
            });
        }
        layer.sort_by(|a, b| a.cost.total_cmp(&b.cost));
        Ok(layer)
    }

    fn round_path(
        &self,
        path: usize,
        leaves: &[Leaf],
        budget: &mut Budget,
    ) -> Result<Vec<[i64; 2]>> {
        let guides = self.nearby(leaves, budget)?;
        let first = &get(leaves, 0)?.arc;
        let [start, _] = first.endpoints()?;
        let [anchor, _] = first.anchors;
        let mut layers = vec![self.candidates(&guides, start, anchor, budget)?];
        if get(&layers, 0)?.is_empty() {
            return Err(Error::Rounding(path));
        }
        for (edge, leaf) in leaves.iter().enumerate() {
            let id = EdgeId { path, edge };
            let [_, end] = leaf.arc.endpoints()?;
            let [_, anchor] = leaf.arc.anchors;
            let mut next = self.candidates(&guides, end, anchor, budget)?;
            if next.is_empty() {
                return Err(Error::Rounding(path));
            }
            let previous = get(&layers, edge)?;
            budget.spend(previous.len() * next.len())?;
            // Aynı noktada biten yollar arasında yalnız en küçük azami hatalı yolu tutmak yeterli.
            for dst in &mut next {
                dst.cost = f64::INFINITY;
                for (index, src) in previous.iter().enumerate() {
                    let target = [src.point, dst.point];
                    if let Some(error) = leaf.arc.checked_error(target, self.policy.max_error)? {
                        let cost = src.cost.max(error);
                        if cost < dst.cost {
                            dst.cost = cost;
                            dst.previous = index;
                        }
                    }
                }
            }
            next.retain(|node| node.cost.is_finite());
            if next.is_empty() {
                return Err(Error::Deviation(id));
            }
            layers.push(next);
        }
        let mut index = layers
            .last()
            .and_then(|last| {
                last.iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| a.cost.total_cmp(&b.cost))
            })
            .map(|(i, _)| i)
            .ok_or(Error::Rounding(path))?;
        let mut ticks = Vec::with_capacity(layers.len());
        for layer in layers.iter().rev() {
            let node = get(layer, index)?;
            ticks.push(node.ticks);
            index = node.previous;
        }
        ticks.reverse();
        Ok(ticks)
    }

    fn attempt(
        &self,
        source: &[Curve],
        spans: &[Vec<Span>],
        paths: &mut [Plan],
        level: u8,
        budget: &mut Budget,
    ) -> Result<Approximation> {
        let mut proofs = Vec::with_capacity(source.len());
        let mut polylines = Vec::with_capacity(source.len());
        for (path, plan) in paths.iter_mut().enumerate() {
            if plan.rounded.is_none() {
                plan.rounded = Some(self.round_path(path, &plan.leaves, budget)?);
            }
            let vertices = plan.rounded.as_ref().ok_or(Error::Mismatch("rounding"))?;
            polylines.push(
                vertices
                    .iter()
                    .map(|&v| grid_point(v, self.grid))
                    .collect::<Result<_>>()?,
            );
            proofs.push(PathProof {
                source: get(source, path)?.clone(),
                ends: plan.leaves.iter().map(|l| l.cut.end).collect(),
                vertices: vertices.clone(),
            });
        }
        let (error_bound, crossings) =
            replay(spans, &polylines, &proofs, self.grid, self.policy, budget)?;
        Ok(Approximation {
            polylines,
            certificate: Certificate {
                version: VERSION,
                level,
                grid: self.grid,
                max_error: self.policy.max_error,
                max_crossing_shift: self.policy.max_crossing_shift,
                error_bound,
                paths: proofs,
                crossings,
            },
        })
    }
}

fn refine(
    spans: &[Vec<Span>],
    paths: &mut [Plan],
    id: EdgeId,
    ratio: u32,
    search: &Search,
    budget: &mut Budget,
) -> Result<bool> {
    let plan = paths.get_mut(id.path).ok_or(Error::Mismatch("path"))?;
    let path = &mut plan.leaves;
    let cut = get(path, id.edge)?.cut;
    let span = get(get(spans, id.path)?, cut.span)?;
    if span.linear() || cut.end - cut.start < 4 {
        return Ok(false);
    }
    let leaf = |c: Cut| -> Result<Leaf> {
        Ok(Leaf {
            cut: c,
            arc: span.piece(c.start, c.end)?,
        })
    };
    for fraction in [ratio, 8, 24, 4, 28] {
        let Ok([a, b]) = cut.split(fraction) else {
            continue;
        };
        let left = leaf(a)?;
        let [_, end] = left.arc.endpoints()?;
        if !search
            .candidates(&search.guides, end, None, budget)?
            .is_empty()
        {
            budget.spend(path.len() - id.edge)?;
            path.splice(id.edge..=id.edge, [left, leaf(b)?]);
            plan.rounded = None;
            return Ok(true);
        }
    }
    Ok(false)
}

/// Find the first grid with a verified approximation under a bounded search.
///
/// Curves can meet at shared endpoints and transverse intersections. An unsupported contact
/// (including tangency, overlap or an inseparable crossing order) fails closed. Refinement is
/// local to a knot span, regardless of how short that span is in native parameter space.
/// The proof covers the chosen grid. The search can miss other feasible roundings.
pub fn certify(source: &[Curve], policy: Options) -> Result<Approximation> {
    policy.spacing(policy.refinements)?;
    let spans = prepare(source)?;
    let mut budget = Budget::new();
    let mut last = Error::Numeric;
    for level in 0..=policy.refinements {
        let grid = policy.spacing(level)?;
        // İkinci bölme oranı, kesişimin tam orta noktaya denk gelmesini önleyebilir.
        for ratio in [16, 15] {
            for rounding in [Rounding::Nearest, Rounding::Lower, Rounding::Upper] {
                let search = Search::new(source, grid, policy, rounding)?;
                let mut paths = partition(&spans, policy.max_error, ratio, &mut budget)?;
                let mut count = paths.iter().map(|p| p.leaves.len()).sum::<usize>();
                for round in 0..=20 {
                    let mut ids = Vec::new();
                    match search.attempt(source, &spans, &mut paths, level, &mut budget) {
                        Ok(candidate) => {
                            for c in excessive_shifts(&candidate.certificate.crossings, policy) {
                                last = Error::CrossingShift(c.first, c.second);
                                ids.extend([c.first, c.second]);
                            }
                            if ids.is_empty() {
                                return Ok(candidate);
                            }
                        }
                        Err(error) => {
                            last = error;
                            match last {
                                Error::Unresolved(a, b) => ids.extend([a, b]),
                                Error::Deviation(id) => ids.push(id),
                                Error::Rounding(_) => break,
                                _ => return Err(last),
                            }
                        }
                    }
                    // Büyük indislerden başlamak, bölünmemiş kenarların indislerini sabit tutar.
                    ids.sort_unstable_by(|a, b| b.cmp(a));
                    ids.dedup();
                    if round == 20 {
                        break;
                    }
                    let mut changed = false;
                    for id in ids {
                        if count == MAX_EDGES {
                            return Err(Error::Limit("edges"));
                        }
                        if refine(&spans, &mut paths, id, ratio, &search, &mut budget)? {
                            changed = true;
                            count += 1;
                        }
                    }
                    if !changed {
                        break;
                    }
                }
            }
        }
    }
    Err(last)
}
