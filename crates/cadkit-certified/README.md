# cadkit-certified

Quantize ordered planar paths to straight segments and check the result against a
geometric error budget. A successful result includes a versioned witness. Another
process can replay it against the original paths and the vertices it actually read.

```rust
use cadkit_certified::{Curve, NurbsCurve, Options, Point2, certify, verify};

let p = Point2::new;
let paths = [
    Curve::Spline(NurbsCurve {
        degree: 2,
        control_points: vec![p(40., 0.), p(50., 6.), p(60., 0.)],
        knots: vec![0., 0., 0., 1., 1., 1.],
        weights: vec![1., 1., 1.],
        periodic: false,
    }),
    Curve::Line([p(0., 2.995), p(100., 2.995)]),
];
let policy = Options {
    max_error: 0.01,
    max_crossing_shift: Some(0.01),
    grid: 0.01,
    refinements: 3,
};
let output = certify(&paths, policy)?;
assert_eq!(output.certificate.crossings.len(), 2);
verify(&paths, &output.polylines, &output.certificate, policy)?;
# Ok::<(), cadkit_certified::Error>(())
```

## Contract

- All coordinates are Cartesian binary64 values in caller units. Every path can move,
  including a straight reference line. The output grid uses signed integer ticks times
  the recorded binary64 spacing, rounded once to binary64. Signed zeros compare equal.
- Inputs are nonzero finite line segments, polylines with straight edges, and clamped,
  nonperiodic degree 1–3 rational B-splines with positive weights. Repeat the first
  polyline vertex to close a ring. Spline validation follows `cadkit-geom`. Every
  nonempty knot span participates, however short its parameter interval.
- The bound applies in both directions along the full paths. Shared vertices are
  preserved. Every proper crossing has a unique partner on the other representation,
  with the same directed sign and traversal order. Nonadjacent edges of a path are
  checked against each other too.
- A small geometric error can move a shallow crossing a long way. Each `Crossing`
  includes an enclosure in drawing coordinates and an upper bound on that movement.
  Set `max_crossing_shift` to enforce a separate limit. `None` leaves it unconstrained.
- The search tries the supplied spacing first, then divides by ten up to `refinements`
  times. The returned grid is the first one this bounded search could certify.
  A failed attempt says nothing about the existence of some other rounding.
- Exact tangencies, overlaps, endpoint-on-interior contacts, triple crossings,
  unresolved arithmetic and exhausted budgets can prevent certification. A rejection
  does not imply the proposed geometry is wrong. No sampled fallback is returned.

## CLI

```sh
cadkit certify source.dxf rounded.dxf --certificate proof.json --max-crossing-shift 0.01
cadkit verify source.dxf rounded.dxf --certificate proof.json --max-crossing-shift 0.01
```

The CLI uses the existing DWG/DXF readers. It requires one populated design model,
no geometry in blocks, no external references or reader warnings, and supported
geometry in the XY plane. Widths, bulges, fitted polylines, closed or fit-point
splines and other entity kinds are rejected. `certify` re-reads the serialized R12
DXF and proof before creating either file. Both paths must be new. `verify` uses the
policy supplied by the caller. By default `--grid` and `--max-error` are 0.01 and
`--refinements` is 3. Crossing displacement has no default limit.

**The proof contains a copy of the source geometry.** Treat it as sensitive whenever
the drawing is sensitive. The claim concerns ordered decoded paths. It excludes file
authenticity, units metadata, styling, entity handles, application semantics, parser
fidelity and acceptance by any particular CAD product. Ordinary DXF export is unchanged.

## Checking a version 1 witness

The verifier uses the same interval predicates as the producer, independently of
the search. It takes the source, actual output and policy separately. JSON transport
requires round-tripping binary64 values (for Rust use `serde_json/float_roundtrip`).
All curve control, knot and weight values are compared against the input. Every
output vertex must equal its reconstructed grid point. The verifier recomputes the
error bound and sorted crossing list, including each enclosure.

### Cover and error

A path records one local end tick per edge. Each nonempty source span begins at zero
and ends at `2^30`. End ticks increase strictly, resetting only after a complete span.
Each straight segment occupies a whole span. Any gap, leftover span or extra edge fails.

For a B-spline span with knots `a < b`, homogeneous Bézier control `j` comes from
de Boor evaluation with `p-j` copies of `a` and `j` copies of `b`, where `p` is the
degree. The same blossom construction restricts a span to an edge's tick interval.
Interval arithmetic encloses each operation outwards. Uncertain signs cannot prove
strict inequalities.

Let `P_i` and `w_i` be the projected controls and positive weights on a subarc. For
grid endpoints `A,B`, define `L_i = A + (i/p)(B-A)`. The rational Bernstein functions
`r_i(t)` form a partition of unity. The curve and grid segment admit the common
parameterization

```
C(t) = sum r_i(t) P_i
L(t) = sum r_i(t) L_i
H(s,t) = (1-s) C(t) + s L(t),   0 <= s,t <= 1
```

`L` visits the segment continuously from end to end. The difference `C-L` is itself
a rational Bézier curve with controls `P_i-L_i` and weights `w_i`. One midpoint
subdivision bounds it by the largest outward Euclidean norm of the residual controls
on both halves. This bounds the distance of matched points everywhere, including
between vertices. Each edge also requires strict forward projection of all consecutive
source control differences on the grid direction.

### Incidence and order

The checker sweeps the boxes of all source controls and target vertices, choosing
the axis with fewer candidate overlaps. For every possible pair it proves one of
the following conditions for the entire deformation `H`.

1. **Separate.** A fixed projection axis strictly separates the two control hulls
   in the same order at both ends of the deformation. Each control moves linearly,
   so the inequality persists.
2. **Joint.** Consecutive subarcs or exactly shared source anchors retain a common
   endpoint. An axis through the moving joint puts the two outgoing paths in
   opposite open half-planes except at the joint.
3. **Crossing.** Each path's endpoints strictly straddle all controls of the other
   along the other grid chord's normal, at both ends of the deformation. The two
   normals are independent. Applied to the difference of the paths on the parameter
   square, these opposite-face signs give a zero by the Poincaré–Miranda theorem.
   Every pair of control directions, including grid directions, must have the same
   strict determinant sign. This proves uniqueness and transverse orientation.

For the last two tests, positive rational weights matter. The derivative is a
positive combination of forward control differences in the interior. One way to see
this is to differentiate the normalized Bernstein sum and pair indices `i < j`.
Each term is proportional to `r_i r_j (j-i) (P_j-P_i) / (t(1-t))`. Secants belong
to the same cone by integration. With strictly separated direction cones, two
distinct crossings would require parallel nonzero secants, which is impossible.

For each crossing, the checker bounds its parameter on each chord by intersecting
two intervals. One comes from solving the chord intersection with the two deviation
bounds as slack. The other projects the partner's swept control hull onto the chord
and includes the first path's deviation. These intervals must be disjoint for
different crossings on the same edge. Thus crossings cannot exchange order or meet.
The intersection of the two inflated Cartesian enclosures contains both crossing
positions. Its diagonal bounds their displacement.

### Search and limits

The producer partitions by span, then uses dynamic programming over neighboring
integer coordinates to minimize the worst certified edge bound for a fixed path,
partition and anchor rounding. It tries nearest, lower and upper anchor roundings,
filters candidates against finite guide lines and locally refines inconclusive
edges. The final checker makes all acceptance decisions.

| Resource | Limit |
| --- | ---: |
| Paths | 4,096 |
| Input points in total / control points per spline | 32,768 / 4,096 |
| Output edges / crossings | 32,768 / 32,768 |
| Absolute grid tick | 2^52 |
| Decimal refinements / local refinement rounds per attempt | 12 / 20 |
| Charged search or replay work units | 4,000,000 |
| CLI certificate size | 16 MiB or the smaller input byte limit |

The work budget charges subdivision, candidate comparisons, guide tests, replayed
edges, shifted entries and sweep pairs. Apply an appropriate byte cap before
deserializing externally supplied certificates in a host application.

## Reproduce the synthetic checks

Run from the workspace root.

```sh
python scripts/buildlock.py cargo test --locked -p cadkit-certified
python scripts/buildlock.py cargo test --locked --release -p cadkit-certified -- --include-ignored --nocapture
python scripts/buildlock.py cargo test --locked -p cadkit-cli --test cli certifi
python scripts/buildlock.py cargo build --locked --release -p cadkit-cli
python scripts/check-certified.py target/release/cadkit
```

The knot study compresses the same quadratic arch between each of the 32,385 ordered
pairs `0 < i < j < 256` with knots `i/256` and `j/256`. The grid study intersects
`y = 3 - 0.03 (x-50)^2` on `[40,60]` with 2,999 horizontal lines, one drawing per
height from 0.001 through 2.999. It compares both analytic roots and independently
interpolated grid intersections to the reported enclosures. The test uses 0.01 for
both initial spacing and curve error, with no additional crossing displacement limit.
These regression results apply only to this synthetic family.

The last command builds a synthetic DXF in a temporary directory with 64 rotated,
translated rational quadratics and their finite cutting lines. It runs both CLI
commands with a 0.01 displacement limit, solves the 128 roots using 75-digit decimal
arithmetic, and independently intersects the rounded segments. It checks the reported
directions, enclosures and displacement bounds. It also checks 128 roots after
rotation, reordering and selective traversal reversal with `cadkit restore`.
The script uses Python's standard library.

## Reusing the checker

`verified_vertices` reconstructs the certified grid paths from a checked witness
and an independent original. `check_correspondence` checks a prescribed span
partition against straight coordinates in a common Cartesian frame without a grid
requirement. [cadkit-restore](https://github.com/TNYCL/cadkit/blob/main/crates/cadkit-restore/README.md)
uses both operations to evaluate analytic recovery after edits. To check a separate
R12 file against its witness, continue to use `verify`.

## License

Copyright 2026 TNYCL ([tnycl.com](https://tnycl.com)). Licensed under either of
[Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
