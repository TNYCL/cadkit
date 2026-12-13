//! Recover analytic paths from edited, certified, straight-edge CAD exports.
//!
//! [`restore`] replays the export proof against the original drawing, matches whole paths
//! without a distance tolerance, then checks the proposed geometry against the **edited**
//! scene, including additions. A geometric match cannot establish authorship or edit intent.
//!
//! ```
//! use cadkit_certified::{Curve, Options, Point2, certify};
//! use cadkit_restore::restore;
//! let source = [Curve::Line([Point2::new(0.001, 0.), Point2::new(2., 0.)])];
//! let policy = Options { grid: 0.01, max_error: 0.01, refinements: 3, max_crossing_shift: None };
//! let export = certify(&source, policy)?;
//! let edited: Vec<_> = export.polylines.into_iter().map(Curve::Polyline).collect();
//! let result = restore(&source, &edited, &export.certificate, policy)?;
//! assert_eq!(result.curves, source);
//! assert_eq!(result.report.recovered, 1);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod matching;
mod motion;
mod scene;

use cadkit_certified::{Certificate, Curve, Options, Point2};
pub use motion::Placement;
use serde::Serialize;
use thiserror::Error;

/// Geometric classification. An unmatched deletion or addition is relative to this
/// matching model. The drawing alone cannot reveal whether a user replaced an object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Status {
    /// Original geometry at its exported position and orientation.
    Restored,
    /// A rigid placement or traversal reversal was replayed.
    Transformed,
    /// Exact collinear subdivisions changed, or compatible fragments were joined.
    Resegmented,
    /// A unique endpoint match remains but the trace changed.
    Modified,
    /// No compatible edited path was found. Nothing was synthesized.
    Deleted,
    /// No compatible original was found. The path was kept.
    Added,
    /// Multiple assignments were possible. No identity was inferred.
    Ambiguous,
    /// A candidate failed the post-edit scene check. The edited paths were kept.
    Unproven,
}

/// One decision, with zero-based indices into each drawing.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PathReport {
    /// Original path, if identified.
    pub source: Option<usize>,
    /// Edited paths in traversal order. Empty for a missing original.
    pub edited: Vec<usize>,
    /// Corresponding output paths. Empty for a missing original.
    pub output: Vec<usize>,
    /// Decision for these paths.
    pub status: Status,
    /// Mapping applied to a recovered path, absent for unchanged edited geometry.
    pub placement: Option<Placement>,
}

/// Bounds checked on all output paths relative to the edited drawing.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SceneCheck {
    /// Global two-sided deviation bound, in drawing units.
    pub error_bound: f64,
    /// Number of proper transverse crossings.
    pub crossings: usize,
    /// Largest crossing displacement bound in drawing units, or zero without crossings.
    pub crossing_shift_bound: f64,
}

/// Reason a proposed replacement could not be validated in the edited scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Reason {
    /// A shared vertex, separation, crossing or crossing order could not be proved.
    UnresolvedContact,
    /// The optional displacement limit for a crossing could not be met.
    CrossingShift,
    /// Deviation or regularity could not be proved for an edge.
    Deviation,
    /// The placed geometry did not pass validation.
    InvalidCurve,
    /// A scene size, work or retry limit was reached.
    Limit,
    /// A numerical bound or the complete correspondence was unavailable.
    Inconclusive,
}

/// Failed check encountered before the final decision. Indices refer to the edits,
/// so they remain stable even when proposed joins are withdrawn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Conflict {
    /// Reason for withdrawing a candidate or abandoning all replacements.
    pub reason: Reason,
    /// Involved edited paths, empty for a scene-wide failure.
    pub edited: Vec<usize>,
}

/// Audit of a restoration. Only entries with a placement recover analytic operands.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    /// Number of original paths replaced by their analytic geometry in the output.
    pub recovered: usize,
    /// Post-edit proof bounds. Absent when the whole scene could not be checked.
    /// In that case every edited path passes through unchanged.
    pub scene: Option<SceneCheck>,
    /// Failed checks, in retry order. A later check may succeed after withdrawals.
    pub conflicts: Vec<Conflict>,
    /// Decisions covering every original and edited path exactly once.
    pub paths: Vec<PathReport>,
}

/// A proposed drawing and its audit. No files are read or written by the library.
#[derive(Debug, Clone, PartialEq)]
pub struct Restoration {
    /// Paths in edited order. Joined fragments occupy their earliest slot.
    pub curves: Vec<Curve>,
    /// One zero-based edited entity index per output, for retaining presentation metadata.
    pub origins: Vec<usize>,
    /// Mapping, decisions and post-edit checks.
    pub report: Report,
}

/// Failure before a conservative restoration can be returned.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The original, proof or caller's policy failed replay.
    #[error(transparent)]
    Certificate(#[from] cadkit_certified::Error),
    /// Expected a finite line or polyline without collapsed edges.
    #[error("invalid or unsupported edited path {0}")]
    InvalidEdit(usize),
    /// A fixed size or work limit was exceeded.
    #[error("restoration limit: {0}")]
    Limit(&'static str),
    /// An internal partition or correspondence is inconsistent.
    #[error("inconsistent path mapping")]
    Mapping,
}

/// Result of a bounded restoration operation.
pub type Result<T> = std::result::Result<T, Error>;

/// Recover a planar drawing. Provide the independent original, a straight-edge edit
/// (possibly empty), the retained witness and the original precision policy in drawing
/// units. Fragments are eligible for joining when their directed endpoints agree exactly.
pub fn restore(
    source: &[Curve],
    edited: &[Curve],
    proof: &Certificate,
    policy: Options,
) -> Result<Restoration> {
    restore_with_join(source, edited, proof, policy, |_, _| true)
}

/// As [`restore`], with an additional veto for joining adjacent edited entities.
/// The callback receives their zero-based indices, in traversal order. For example,
/// require matching layers and styles, or return `false` to forbid all joins.
pub fn restore_with_join(
    source: &[Curve],
    edited: &[Curve],
    proof: &Certificate,
    policy: Options,
    can_join: impl Fn(usize, usize) -> bool,
) -> Result<Restoration> {
    let grid = cadkit_certified::verified_vertices(source, proof, policy)?;
    let paths = matching::assign(source, &grid, edited, can_join)?;
    scene::validate(source, edited, proof, &grid, paths, policy)
}

fn at<T>(items: &[T], index: usize) -> Result<&T> {
    items.get(index).ok_or(Error::Mapping)
}

fn at_mut<T>(items: &mut [T], index: usize) -> Result<&mut T> {
    items.get_mut(index).ok_or(Error::Mapping)
}

fn straight(curve: &Curve, index: usize) -> Result<&[Point2]> {
    match curve {
        Curve::Line(p) => Ok(p),
        Curve::Polyline(p) => Ok(p),
        Curve::Spline(_) => Err(Error::InvalidEdit(index)),
    }
}

#[cfg(test)]
mod tests;
