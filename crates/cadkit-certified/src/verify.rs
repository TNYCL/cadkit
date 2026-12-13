//! Proof replay. There are deliberately no calls into the grid or subdivision search.

use super::span::{Span, prepare};
use super::topology::{self, Edge};
use super::{
    Budget, Certificate, Crossing, Curve, EdgeId, Error, MAX_CROSSINGS, MAX_EDGES, Options,
    PathProof, Point2, Result, SPAN_END, VERSION, get, grid_point,
};

/// Recompute every geometric claim for the supplied source and actual output polylines.
///
/// The caller provides the policy independently of the certificate. Vertex order and binary64
/// values must agree exactly (signed zeros compare equal). File bytes, entity handles, style,
/// provenance and authenticity are outside the scope. A successful replay proves the
/// selected grid meets the policy. It does not establish that coarser grids are impossible.
pub fn verify(
    source: &[Curve],
    output: &[Vec<Point2>],
    proof: &Certificate,
    policy: Options,
) -> Result<()> {
    if proof.version != VERSION
        || policy.spacing(proof.level)? != proof.grid
        || policy.max_error != proof.max_error
        || policy.max_crossing_shift != proof.max_crossing_shift
    {
        return Err(Error::Mismatch("version or precision policy"));
    }
    if proof.crossings.len() > MAX_CROSSINGS {
        return Err(Error::Limit("crossings"));
    }
    let spans = prepare(source)?;
    if source.len() != proof.paths.len()
        || source.iter().zip(&proof.paths).any(|(a, b)| *a != b.source)
    {
        return Err(Error::Mismatch("source"));
    }
    let (bound, crossings) = replay(
        &spans,
        output,
        &proof.paths,
        proof.grid,
        policy,
        &mut Budget::new(),
    )?;
    if let Some(c) = excessive_shifts(&crossings, policy).next() {
        return Err(Error::CrossingShift(c.first, c.second));
    }
    if proof.error_bound != bound || proof.crossings != crossings {
        return Err(Error::Mismatch("deviation or crossing list"));
    }
    Ok(())
}

pub(crate) fn excessive_shifts(
    crossings: &[Crossing],
    policy: Options,
) -> impl Iterator<Item = &Crossing> {
    crossings.iter().filter(move |c| {
        policy
            .max_crossing_shift
            .is_some_and(|limit| c.shift_bound > limit)
    })
}

pub(crate) fn replay(
    spans: &[Vec<Span>],
    output: &[Vec<Point2>],
    paths: &[PathProof],
    grid: f64,
    policy: Options,
    budget: &mut Budget,
) -> Result<(f64, Vec<Crossing>)> {
    if paths.len() != output.len() || spans.len() != paths.len() {
        return Err(Error::Mismatch("path count"));
    }
    let mut edges = Vec::new();
    let mut bound: f64 = 0.;
    for (path, ((arcs, vertices), witness)) in spans.iter().zip(output).zip(paths).enumerate() {
        let count = witness.ends.len();
        if count > MAX_EDGES - edges.len() {
            return Err(Error::Limit("edges"));
        }
        if vertices.len() != count + 1 || witness.vertices.len() != vertices.len() {
            return Err(Error::Mismatch("vertex count"));
        }
        budget.spend(count)?;
        for (&point, &ticks) in vertices.iter().zip(&witness.vertices) {
            if grid_point(ticks, grid)? != point {
                return Err(Error::Mismatch("output vertex"));
            }
        }
        let (mut span, mut start) = (0, 0);
        for (edge, &end) in witness.ends.iter().enumerate() {
            let arc = get(arcs, span)?.piece(start, end)?;
            let target = [*get(vertices, edge)?, *get(vertices, edge + 1)?];
            let checked = Edge::new(EdgeId { path, edge }, arc, target, policy.max_error)?;
            bound = bound.max(checked.error);
            edges.push(checked);
            start = end;
            if end == SPAN_END {
                span += 1;
                start = 0;
            }
        }
        if span != arcs.len() || start != 0 {
            return Err(Error::Mismatch("incomplete span coverage"));
        }
    }
    Ok((bound, topology::check(&edges, budget)?))
}
