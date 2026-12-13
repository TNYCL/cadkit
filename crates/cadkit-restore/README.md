# cadkit-restore

Recover supported analytic CAD paths after editing a straight-edge export. Keep the
independent original and the JSON witness created by [cadkit-certified](https://github.com/TNYCL/cadkit/blob/main/crates/cadkit-certified/README.md).
The library uses pure Rust and has no file format, GPU or application dependency.

For example, a rational spline exported to R12 becomes a series of chords. An editor
can reorder the entities, reverse the path or split it into lines. Restore can recover
the original degree, weights, knots and control points when the trace still matches.
Moving a single corner away from that trace normally keeps the edited polyline.
A crossing with a newly added segment can also prevent recovery.

## CLI

After exporting, edit a copy of `export.dxf` and save it as `edited.dxf`.

```sh
cadkit certify original.dxf export.dxf --certificate proof.json
cadkit restore edited.dxf --source original.dxf --certificate proof.json --dry-run
cadkit restore edited.dxf --source original.dxf --certificate proof.json \
    --output restored.dxf --report decisions.json
```

The original may be DWG or DXF within the certification profile. The edited DXF
must contain only straight XY lines and zero-width straight polylines in a single
model. Deleting every path is allowed. No reader warnings, block geometry, external
references, thickness, fitted polylines or unsupported entities are accepted.
Use the same drawing units and precision arguments throughout. Explicitly conflicting
units are rejected. An undeclared unit requires the caller to ensure consistency.

Both modes serialize the proposed R2018 DXF in memory and read it back. The CLI checks
curve operands, declared units, layer, color, linetype, lineweight, visibility and
attributes before creating any files. Only fragments with compatible presentation,
equal format properties and no attributes can join. The output uses the edited
document's presentation. Native handles, opaque metadata, raw records and exact file
bytes have no round-trip guarantee. Existing files are never overwritten.

Both modes print the same JSON report. `--report` additionally saves it when writing
a new DXF. A completed run can have zero recoveries. Inspect `recovered`, `scene`,
`conflicts` and the individual decisions before accepting a result.

## Rust API

```rust
use cadkit_certified::{Curve, Options, Point2, certify};
use cadkit_restore::{Status, restore};

let source = [Curve::Line([Point2::new(0.001, 0.), Point2::new(2., 0.)])];
let policy = Options {
    grid: 0.01, max_error: 0.01, max_crossing_shift: None, refinements: 3,
};
let export = certify(&source, policy)?;
let edited: Vec<_> = export.polylines.into_iter().map(Curve::Polyline).collect();
let result = restore(&source, &edited, &export.certificate, policy)?;
assert_eq!(result.report.paths[0].status, Status::Restored);
assert_eq!(result.curves, source);
# Ok::<(), Box<dyn std::error::Error>>(())
```

Use `restore_with_join` to supply a predicate on adjacent edited indices. Return
`false` to disallow joining. Output follows edited order, with joined paths occupying
their earliest slot. `origins` maps each output to an edited entity. All path indices
are zero-based. A report row may reference several fragments or no output at all.

| Decision | Effect |
| --- | --- |
| `RESTORED` | Recover original operands at their exported position. |
| `TRANSFORMED` | Apply a replayed rigid placement or reverse traversal. |
| `RESEGMENTED` | Recover across exact collinear subdivisions or a compatible chain. A placement may also apply. |
| `MODIFIED` | Retain a different trace with a uniquely associated endpoint. |
| `DELETED` | Leave an unmatched original absent. |
| `ADDED` | Keep an unmatched edited path. |
| `AMBIGUOUS` | Preserve all involved edits and report unmatched originals separately. |
| `UNPROVEN` | Withdraw a proposed replacement and keep the original edits. |

## What is checked

1. **Independent replay.** `verified_vertices` reconstructs the exported grid paths
   and checks the witness, original paths and caller-supplied precision policy. Use
   lossless binary64 decoding for proof JSON, for example `serde_json/float_roundtrip`.
   The proof contains source coordinates. It is unsigned and provides no provenance
   or authenticity guarantee. Use `cadkit verify` to validate a separate export file.
2. **Geometric correspondence.** First match traces in place, then search remaining
   paths for proper rotations and translations, in either traversal direction.
   Vertex counts and chord lengths reduce the search. Every accepted placement must
   reproduce the entire directed trace exactly in binary64. The deviation budget is
   never used as an edit tolerance. Only forward collinear interior points may be
   omitted, using the robust orientation predicate within a safe exponent range.
   Joining requires exact directed endpoints and an unbranched maximal open chain.
   Quarter turns use exact axis permutations. For other rotations the search tries
   the estimated angle and its two one-turn equivalents, each with up to 16 adjacent
   binary64 values on either side. It computes sine and cosine together. If a nearby
   angle with the same translation reproduces all but one vertex of a trace with
   at least three vertices, recovery is withheld as ambiguous. Nonzero translation
   components must each be observable at two or more vertices.
3. **Assignment.** A candidate must uniquely claim its source and every edited
   fragment. A symmetric path can admit two orientations. If they give different
   analytic geometry, a choice requires exactly one orientation consistent with
   the common rigid frame of all unambiguous matches in that pass. Otherwise it
   remains ambiguous. Reversal negates the reversed knot vector and reverses
   weights and control points. Negation preserves even very small knot intervals.
4. **Whole-scene check.** `check_correspondence` checks recovered paths against the
   matched chords and every retained edit against itself. Complete parameter
   coverage, two-sided error, shared joints, directed crossing incidence, order and
   any requested crossing displacement limit must hold. A failed check withdraws
   the implicated proposals and retries. A scene-wide failure retains every edit,
   with `scene: null` and zero recoveries. `conflicts` reports failed attempts even
   if a later check succeeds.

The matching model establishes geometric compatibility. Intent is unknowable from
coordinates alone. Replacing a path by an identical copy is indistinguishable from
keeping it. Moving all its points to another congruent trace can also count as a
rigid edit. A different floating-point evaluation order, decimal rewriting or a
different segmentation of noncollinear chords may prevent recovery. General scaling,
reflection, shear, circular shifts of ring vertices and approximate curve fitting
are outside the search. A changed and moved path without a common endpoint can be
reported as a deletion and an addition. In that case the edit is still kept.

## Limits and regression checks

The original obeys the certificate limits. Edits are bounded to 4,096 paths and
32,768 edges. Matching allows 4,000,000 charged work units. Each of up to 16 scene
checks uses the certificate checker's own limits, including 32,768 input points.
An invalid witness, unsupported edit or exhausted matching budget returns an error.
The CLI caps proof input at 16 MiB or the smaller user input limit. Library callers
must bound input bytes before deserialization.

Run these commands from the workspace root.

```sh
python scripts/buildlock.py cargo test --locked -p cadkit-restore
python scripts/buildlock.py cargo test --locked --release -p cadkit-restore -- --include-ignored
python scripts/buildlock.py cargo test --locked -p cadkit-cli --test cli restore_
python scripts/buildlock.py cargo build --locked --release -p cadkit-cli
python scripts/check-certified.py target/release/cadkit
```

The longer test pairs 50,000 placements of 100 rational quadratic paths with
50,000 single-coordinate edits. Each edit moves one grid step or one representable
binary64 value. A separate study exercises 90 oblique rotations, both with and
without translation, and changes individual coordinates by one binary64 step.
The Python check independently reads ASCII DXF groups and solves
128 crossings of 64 restored rational quadratics using 75-digit decimal arithmetic.
All inputs are synthetic. External application acceptance requires separate testing.

## License

Copyright 2026 TNYCL ([tnycl.com](https://tnycl.com)). Licensed under either of
[Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
