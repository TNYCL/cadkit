//! Proof replay. There are deliberately no calls into the grid or subdivision search.

use super::span::{Span, prepare};
use super::topology::{self, Edge};
use super::{
    Budget, Certificate, Crossing, Curve, EdgeId, Error, MAX_CROSSINGS, MAX_EDGES, MAX_PATHS,
    Options, PathProof, Point2, Result, SPAN_END, VERSION, get, grid_point,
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

/// Reconstruct the certified grid paths after checking every claim against a separate source
/// and caller policy. This checks the witness itself. Use [`verify`] to check an external file.
pub fn verified_vertices(
    source: &[Curve],
    proof: &Certificate,
    policy: Options,
) -> Result<Vec<Vec<Point2>>> {
    if proof.paths.len() > MAX_PATHS {
        return Err(Error::Limit("paths"));
    }
    if proof.paths.len() != source.len() {
        return Err(Error::Mismatch("path count"));
    }
    let mut remaining = MAX_EDGES;
    let mut vertices = Vec::with_capacity(proof.paths.len());
    for path in &proof.paths {
        remaining = remaining
            .checked_sub(path.ends.len())
            .ok_or(Error::Limit("edges"))?;
        if path.vertices.len() != path.ends.len() + 1 {
            return Err(Error::Mismatch("vertex count"));
        }
        vertices.push(
            path.vertices
                .iter()
                .map(|&t| grid_point(t, proof.grid))
                .collect::<Result<_>>()?,
        );
    }
    verify(source, &vertices, proof, policy)?;
    Ok(vertices)
}

/// A prescribed correspondence between one analytic path and a straight path in drawing units.
/// Unlike a grid witness, the straight vertices can be in a rotated or translated frame.
#[derive(Debug, Clone, Copy)]
pub struct Correspondence<'a> {
    /// Straight path vertices in traversal order.
    pub vertices: &'a [Point2],
    /// One local end tick per edge, with the same convention as [`PathProof::ends`].
    pub ends: &'a [u32],
}

/// Recomputed geometric bounds on a prescribed correspondence.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviationReport {
    /// Global two-sided deviation bound in drawing units.
    pub error_bound: f64,
    /// Crossings in directed edge order, including their displacement bounds.
    pub crossings: Vec<Crossing>,
}

/// Check a continuous deformation to arbitrary straight paths. Both operands must use the
/// same Cartesian frame. This checks complete span coverage, deviation, incidence, order
/// and optional crossing displacement in drawing units. It makes no quantization claim.
pub fn check_correspondence(
    source: &[Curve],
    targets: &[Correspondence<'_>],
    max_error: f64,
    max_crossing_shift: Option<f64>,
) -> Result<DeviationReport> {
    if !max_error.is_finite()
        || max_error <= 0.
        || max_crossing_shift.is_some_and(|d| !d.is_finite() || d <= 0.)
    {
        return Err(Error::InvalidPolicy);
    }
    let spans = prepare(source)?;
    let (error_bound, crossings) = check_partition(&spans, targets, max_error, &mut Budget::new())?;
    if let Some(limit) = max_crossing_shift
        && let Some(c) = crossings.iter().find(|c| c.shift_bound > limit)
    {
        return Err(Error::CrossingShift(c.first, c.second));
    }
    Ok(DeviationReport {
        error_bound,
        crossings,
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
    let mut remaining = MAX_EDGES;
    let mut targets = Vec::with_capacity(paths.len());
    for (witness, vertices) in paths.iter().zip(output) {
        remaining = remaining
            .checked_sub(witness.ends.len())
            .ok_or(Error::Limit("edges"))?;
        if vertices.len() != witness.ends.len() + 1 || witness.vertices.len() != vertices.len() {
            return Err(Error::Mismatch("vertex count"));
        }
        for (&point, &ticks) in vertices.iter().zip(&witness.vertices) {
            if grid_point(ticks, grid)? != point {
                return Err(Error::Mismatch("output vertex"));
            }
        }
        targets.push(Correspondence {
            vertices,
            ends: &witness.ends,
        });
    }
    check_partition(spans, &targets, policy.max_error, budget)
}

fn check_partition(
    spans: &[Vec<Span>],
    targets: &[Correspondence<'_>],
    max_error: f64,
    budget: &mut Budget,
) -> Result<(f64, Vec<Crossing>)> {
    if spans.len() != targets.len() {
        return Err(Error::Mismatch("path count"));
    }
    let mut edges = Vec::new();
    let mut bound: f64 = 0.;
    for (path, (arcs, target)) in spans.iter().zip(targets).enumerate() {
        let count = target.ends.len();
        let vertices = target.vertices;
        if count > MAX_EDGES - edges.len() {
            return Err(Error::Limit("edges"));
        }
        if vertices.len() != count + 1 {
            return Err(Error::Mismatch("vertex count"));
        }
        budget.spend(count)?;
        if vertices
            .iter()
            .any(|p| !p.x.is_finite() || !p.y.is_finite())
        {
            return Err(Error::Numeric);
        }
        let (mut span, mut start) = (0, 0);
        for (edge, &end) in target.ends.iter().enumerate() {
            let arc = get(arcs, span)?.piece(start, end)?;
            let target = [*get(vertices, edge)?, *get(vertices, edge + 1)?];
            let checked = Edge::new(EdgeId { path, edge }, arc, target, max_error)?;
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
