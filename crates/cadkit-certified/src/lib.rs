//! Grid-constrained approximation of planar paths with replayable geometric certificates.
//!
//! [`certify`] searches a finite sequence of grids. [`verify`] checks the original paths,
//! actual output vertices and an untrusted certificate against the caller's policy.
//! It never runs the search. An inconclusive proof is an error.
//!
//! Coordinates and distances are in the caller's Cartesian units. The input `f64` values
//! themselves define the geometry. No implicit tolerance, snapping or unit conversion is
//! applied to the input.
//!
//! ```
//! use cadkit_certified::{Curve, Options, Point2, certify, verify};
//!
//! let paths = [
//!     Curve::Line([Point2::new(0., 1.), Point2::new(4., 1.)]),
//!     Curve::Line([Point2::new(2., 0.), Point2::new(2., 3.)]),
//! ];
//! let policy = Options {
//!     max_error: 0.01, max_crossing_shift: Some(0.01), grid: 0.01, refinements: 3,
//! };
//! let result = certify(&paths, policy)?;
//! assert_eq!(result.certificate.crossings.len(), 1);
//! verify(&paths, &result.polylines, &result.certificate, policy)?;
//! # Ok::<(), cadkit_certified::Error>(())
//! ```

mod interval;
mod search;
mod span;
mod topology;
mod verify;

pub use cadkit_geom::{Bounds2, NurbsCurve, Point2};
pub use search::certify;
use serde::{Deserialize, Serialize};
use thiserror::Error;
pub use verify::{
    Correspondence, DeviationReport, check_correspondence, verified_vertices, verify,
};

/// Upper bound on input points across all paths and on the total number of output edges.
pub const MAX_EDGES: usize = 32_768;
/// Maximum number of input paths.
pub const MAX_PATHS: usize = 4_096;
/// Last local parameter tick of each nonempty knot span or straight segment.
pub const SPAN_END: u32 = 1 << 30;
/// Format identifier of this certificate and its proof rules.
pub const VERSION: u8 = 1;

const MAX_WORK: usize = 4_000_000;
const MAX_CROSSINGS: usize = 32_768;

/// An ordered, directed, planar path. Shared endpoints must agree exactly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Curve {
    /// A finite straight segment.
    Line([Point2; 2]),
    /// Straight segments in traversal order. Repeat the first vertex to close a ring.
    Polyline(Vec<Point2>),
    /// A clamped, nonperiodic rational B-spline of degree 1–3 with positive weights.
    Spline(NurbsCurve),
}

/// Caller-selected precision policy. Verification requires the same allowed grid ladder.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    /// Positive finite upper bound on Euclidean deviation, in drawing units.
    pub max_error: f64,
    /// Optional positive finite upper limit on crossing displacement in drawing units.
    pub max_crossing_shift: Option<f64>,
    /// Coarsest spacing in drawing units. The origin is (0, 0).
    pub grid: f64,
    /// Maximum number of successive divisions of the grid spacing by ten, from 0 to 12.
    pub refinements: u8,
}

impl Options {
    fn spacing(self, level: u8) -> Result<f64> {
        if !(self.max_error.is_finite()
            && self.max_error > 0.
            && self.grid.is_finite()
            && self.grid > 0.)
            || self
                .max_crossing_shift
                .is_some_and(|x| !x.is_finite() || x <= 0.)
            || self.refinements > 12
            || level > self.refinements
        {
            return Err(Error::InvalidPolicy);
        }
        let mut spacing = self.grid;
        for _ in 0..level {
            spacing /= 10.;
        }
        if spacing == 0. {
            return Err(Error::InvalidPolicy);
        }
        Ok(spacing)
    }
}

/// An output segment, addressed by zero-based path and segment indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EdgeId {
    /// Input path index in traversal order.
    pub path: usize,
    /// Index of the segment's start vertex in the output path.
    pub edge: usize,
}

/// A unique transverse crossing between two directed edges and their source subarcs.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Crossing {
    /// Lexicographically smaller edge.
    pub first: EdgeId,
    /// Lexicographically larger edge.
    pub second: EdgeId,
    /// Sign of the determinant of the first and second tangents (+1 or −1).
    pub orientation: i8,
    /// Cartesian enclosure of the source and grid crossing throughout the deformation.
    pub enclosure: Bounds2,
    /// Upper bound on how far this crossing can move, in drawing units.
    pub shift_bound: f64,
}

/// Witness for a single path. Each pair of successive vertices covers one subarc.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathProof {
    /// Original operands in drawing units. Checked against the independently supplied source.
    pub source: Curve,
    /// Increasing local end ticks, restarting at zero after each [`SPAN_END`].
    pub ends: Vec<u32>,
    /// Signed integer grid coordinates, one more vertex than end ticks.
    pub vertices: Vec<[i64; 2]>,
}

/// A replayable geometric witness. Use lossless binary64 serialization for floats
/// (for JSON, enable `serde_json/float_roundtrip`). Always verify against trusted inputs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Certificate {
    /// Proof format and algorithm version.
    pub version: u8,
    /// Selected number of decimal refinements.
    pub level: u8,
    /// Grid spacing in drawing units.
    pub grid: f64,
    /// Requested maximum deviation in drawing units.
    pub max_error: f64,
    /// Requested crossing displacement limit, if any, in drawing units.
    pub max_crossing_shift: Option<f64>,
    /// Recomputed upper bound on the two-sided Euclidean deviation, in drawing units.
    pub error_bound: f64,
    /// Source operands, span partitions and grid points in input order.
    pub paths: Vec<PathProof>,
    /// All proper crossings in canonical edge order. Shared endpoints are checked separately.
    pub crossings: Vec<Crossing>,
}

/// The grid search succeeded. The polylines are in input order and include both endpoints.
#[derive(Debug, Clone, PartialEq)]
pub struct Approximation {
    /// Quantized coordinates in drawing units, ready for export.
    pub polylines: Vec<Vec<Point2>>,
    /// Proof to retain alongside the exported geometry.
    pub certificate: Certificate,
}

/// A failure to establish the requested guarantee. Never interpret an error as disjointness.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum Error {
    /// Invalid error, grid or refinement limit.
    #[error("expected finite positive lengths, and at most 12 decimal refinements")]
    InvalidPolicy,
    /// Invalid or unsupported geometry at a zero-based path index.
    #[error("invalid or unsupported source path {0}")]
    InvalidCurve(usize),
    /// Empty geometry or a fixed size or work limit was reached.
    #[error("certification resource limit or invalid count: {0}")]
    Limit(&'static str),
    /// An interval operation could not provide a finite enclosure.
    #[error("could not bound the calculation in binary64")]
    Numeric,
    /// The distance or monotonicity proof failed on one subarc.
    #[error("cannot certify deviation or regularity on {0:?}")]
    Deviation(EdgeId),
    /// No valid sequence of adjacent grid vertices was found.
    #[error("no admissible grid rounding found for path {0}")]
    Rounding(usize),
    /// Disjointness, a shared endpoint, a crossing or its order could not be proven.
    #[error("unresolved contact or crossing order between {0:?} and {1:?}")]
    Unresolved(EdgeId, EdgeId),
    /// A crossing may move farther than the caller permits.
    #[error("crossing displacement cannot be bounded within policy between {0:?} and {1:?}")]
    CrossingShift(EdgeId, EdgeId),
    /// A replayed claim disagrees with the supplied operands or the computed proof.
    #[error("certificate mismatch: {0}")]
    Mismatch(&'static str),
}

/// Result of a bounded certification or verification operation.
pub type Result<T> = std::result::Result<T, Error>;

struct Budget(usize);

impl Budget {
    fn new() -> Self {
        Self(MAX_WORK)
    }

    fn spend(&mut self, count: usize) -> Result<()> {
        self.0 = self.0.checked_sub(count).ok_or(Error::Limit("work"))?;
        Ok(())
    }
}

fn get<T>(slice: &[T], index: usize) -> Result<&T> {
    slice.get(index).ok_or(Error::Mismatch("index"))
}

fn grid_point(ticks: [i64; 2], spacing: f64) -> Result<Point2> {
    let [x, y] = ticks;
    if x.unsigned_abs().max(y.unsigned_abs()) > 1 << 52 {
        return Err(Error::Numeric);
    }
    let point = Point2::new(x as f64 * spacing, y as f64 * spacing);
    point.validate().map_err(|_| Error::Numeric)?;
    Ok(point)
}

#[cfg(test)]
mod tests;
