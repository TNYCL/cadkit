use super::*;
use cadkit_certified::{Approximation, MAX_EDGES, MAX_PATHS, NurbsCurve, certify};

const POLICY: Options = Options {
    max_error: 0.01,
    max_crossing_shift: None,
    grid: 0.01,
    refinements: 3,
};
const P: fn(f64, f64) -> Point2 = Point2::new;

fn arch() -> Curve {
    let (a, b) = (1. / 256., 2. / 256.);
    Curve::Spline(NurbsCurve {
        degree: 2,
        control_points: vec![
            P(0., 0.),
            P(20., 0.),
            P(40., 0.),
            P(50., 6.),
            P(60., 0.),
            P(80., 0.),
            P(100., 0.),
        ],
        weights: vec![1.; 7],
        knots: vec![0., 0., 0., a, a, b, b, 1., 1., 1.],
        periodic: false,
    })
}

fn export(source: &[Curve]) -> Approximation {
    certify(source, POLICY).unwrap()
}

fn restored(source: &[Curve], edits: &[Curve], proof: &Certificate) -> Restoration {
    let result = restore(source, edits, proof, POLICY).unwrap();
    let mut slots: Vec<_> = result
        .report
        .paths
        .iter()
        .flat_map(|p| p.edited.iter().copied())
        .collect();
    slots.sort_unstable();
    assert_eq!(slots, (0..edits.len()).collect::<Vec<_>>());
    let mut slots: Vec<_> = result
        .report
        .paths
        .iter()
        .flat_map(|p| p.output.iter().copied())
        .collect();
    slots.sort_unstable();
    assert_eq!(slots, (0..result.curves.len()).collect::<Vec<_>>());
    assert_eq!(
        result
            .report
            .paths
            .iter()
            .filter_map(|p| p.source)
            .collect::<Vec<_>>(),
        (0..source.len()).collect::<Vec<_>>()
    );
    assert_eq!(result.origins.len(), result.curves.len());
    if result.report.recovered > 0 {
        assert!(result.report.scene.as_ref().unwrap().error_bound <= POLICY.max_error);
    }
    result
}

#[test]
fn round_trip_with_reordering_and_crossings() {
    let source = [arch(), Curve::Line([P(0., 2.995), P(100., 2.995)])];
    let policy = Options {
        max_crossing_shift: Some(0.01),
        ..POLICY
    };
    let export = certify(&source, policy).unwrap();
    let edited = export
        .polylines
        .into_iter()
        .rev()
        .map(Curve::Polyline)
        .collect::<Vec<_>>();
    let result = restore(&source, &edited, &export.certificate, policy).unwrap();
    assert_eq!(result.curves, [source[1].clone(), source[0].clone()]);
    assert_eq!(result.report.recovered, 2);
    assert_eq!(result.report.paths[0].output, [1]);
    let check = result.report.scene.unwrap();
    assert_eq!(check.crossings, 2);
    assert!(check.crossing_shift_bound <= 0.01);
}

#[test]
fn rigid_placements_and_reversals_preserve_narrow_spans() {
    let source = [arch()];
    let certified = export(&source);
    let grid = &certified.polylines[0];
    let (s, c) = 0.3_f64.sin_cos();
    for (cos, sin) in [(1., 0.), (0., 1.), (-1., 0.), (0., -1.), (c, s)] {
        for delta in [P(0., 0.), P(7.25, -11.), P(-10., 30.)] {
            for reversed in [true, false] {
                let m = Placement {
                    cos,
                    sin,
                    translation: delta,
                    reversed,
                };
                let edited = Curve::Polyline(m.placed(grid));
                let result = restored(&source, &[edited], &certified.certificate);
                assert_eq!(result.report.paths[0].placement, Some(m), "{m:?}");
                let Curve::Spline(out) = &result.curves[0] else {
                    panic!()
                };
                assert_eq!(out.control_points[3], m.apply(P(50., 6.)));
                assert_eq!(out.knots[3], if reversed { -2. / 256. } else { 1. / 256. });
            }
        }
    }
}

#[test]
fn reverse_preserves_weights_and_does_not_collapse_tiny_knots() {
    let Curve::Spline(mut spline) = arch() else {
        panic!()
    };
    spline.knots = vec![0., 0., 0., 1e-200, 1e-200, 2e-200, 2e-200, 1., 1., 1.];
    spline.weights[1] = 1.5;
    let source = [Curve::Spline(spline)];
    let mut certified = export(&source);
    certified.polylines[0].reverse();
    let edited = [Curve::Polyline(certified.polylines.remove(0))];
    let result = restored(&source, &edited, &certified.certificate);
    let Curve::Spline(out) = &result.curves[0] else {
        panic!()
    };
    assert_eq!(out.weights[5], 1.5);
    assert_eq!(out.knots[3], -2e-200);
    assert_eq!(out.knots[5], -1e-200);
}

#[test]
fn collinear_subdivision_and_shuffled_fragments_require_identical_trace() {
    let source = [arch()];
    let certified = export(&source);
    let mut path = certified.polylines[0].clone();
    path.insert(1, P(10., 0.));
    let edits = [
        Curve::Polyline(path[12..].to_vec()),
        Curve::Line([path[0], path[1]]),
        Curve::Polyline(path[1..=12].to_vec()),
    ];
    let result = restored(&source, &edits, &certified.certificate);
    assert_eq!(result.curves, source);
    assert_eq!(result.report.paths[0].edited, [1, 2, 0]);
    assert_eq!(result.report.paths[0].status, Status::Resegmented);
    let blocked = restore_with_join(&source, &edits, &certified.certificate, POLICY, |_, _| {
        false
    })
    .unwrap();
    assert_eq!(blocked.curves, edits);
    let mut branched = edits.to_vec();
    branched.push(Curve::Line([path[1], P(10., -3.)]));
    assert_eq!(
        restored(&source, &branched, &certified.certificate).curves,
        branched
    );
    path[1].y = 1e-14;
    let edits = [Curve::Polyline(path)];
    let result = restored(&source, &edits, &certified.certificate);
    assert_eq!(result.report.paths[0].status, Status::Modified);
    assert_eq!(result.curves, edits);
}

#[test]
fn trace_never_erases_backtracking_or_near_collinearity() {
    let a = P(0., 0.);
    let b = P(1., 1.);
    let c = P(2., 2.);
    assert_eq!(motion::trace(&[a, b, c]), [a, c]);
    assert_eq!(motion::trace(&[a, c, b]), [a, c, b]);
    assert_eq!(motion::trace(&[a, P(1., 1_f64.next_up()), c]).len(), 3);
    assert_eq!(motion::trace(&[a, P(1., 1e-280), P(2., 0.)]).len(), 3);
}

#[test]
fn one_coordinate_edit_never_uses_the_export_tolerance() {
    let source = [arch()];
    let certified = export(&source);
    for i in 0..certified.polylines[0].len() {
        let mut path = certified.polylines[0].clone();
        path[i].y = path[i].y.next_up();
        let edits = [Curve::Polyline(path)];
        let result = restored(&source, &edits, &certified.certificate);
        assert_eq!(
            result.report.paths[0].status,
            Status::Modified,
            "vertex {i}"
        );
        assert_eq!(result.curves, edits);
    }
}

#[test]
fn addition_modification_deletion_and_recovery_in_one_scene() {
    let source = [
        arch(),
        Curve::Line([P(3., 10.), P(5., 10.)]),
        Curve::Line([P(3., 20.), P(7., 20.)]),
    ];
    let certified = export(&source);
    let edits = [
        Curve::Line([P(3., 10.), P(6., 10.)]),
        Curve::Polyline(certified.polylines[0].clone()),
        Curve::Line([P(10., 15.), P(16., 15.)]),
    ];
    let result = restored(&source, &edits, &certified.certificate);
    assert_eq!(
        result.curves,
        [edits[0].clone(), source[0].clone(), edits[2].clone()]
    );
    let decisions: Vec<_> = result.report.paths.iter().map(|p| p.status).collect();
    assert_eq!(
        decisions,
        [
            Status::Restored,
            Status::Modified,
            Status::Deleted,
            Status::Added
        ]
    );
    let empty = restored(&source, &[], &certified.certificate);
    assert!(empty.curves.is_empty());
    assert!(
        empty
            .report
            .paths
            .iter()
            .all(|p| p.status == Status::Deleted)
    );
}

#[test]
fn a_new_intersection_blocks_only_the_affected_recovery() {
    let source = [
        Curve::Line([P(0., 0.004), P(100., 0.004)]),
        Curve::Line([P(0., 10.003), P(10., 10.003)]),
    ];
    let certified = export(&source);
    let edits = [
        Curve::Polyline(certified.polylines[0].clone()),
        Curve::Line([P(50., 0.002), P(50., 0.006)]),
        Curve::Polyline(certified.polylines[1].clone()),
    ];
    let result = restored(&source, &edits, &certified.certificate);
    assert_eq!(result.report.paths[0].status, Status::Unproven);
    assert_eq!(
        result.report.conflicts,
        [Conflict {
            reason: Reason::UnresolvedContact,
            edited: vec![0, 1]
        }]
    );
    assert_eq!(result.report.recovered, 1);
    assert_eq!(
        result.curves,
        [edits[0].clone(), edits[1].clone(), source[1].clone()]
    );
    assert_eq!(result.report.scene.unwrap().crossings, 0);
}

#[test]
fn indistinguishable_sources_and_duplicate_edits_are_never_assigned_by_order() {
    let source = [
        Curve::Line([P(0., 0.004), P(5., 0.004)]),
        Curve::Line([P(0., 10.003), P(5., 10.003)]),
    ];
    let edited = [Curve::Line([P(0., 3.), P(5., 3.)])];
    let certified = export(&source);
    let result = restored(&source, &edited, &certified.certificate);
    assert_eq!(result.curves, edited);
    assert!(
        result
            .report
            .paths
            .iter()
            .all(|p| p.status == Status::Ambiguous)
    );
    let single = [arch()];
    let certified = export(&single);
    let edits = vec![Curve::Polyline(certified.polylines[0].clone()); 2];
    let result = restored(&single, &edits, &certified.certificate);
    assert_eq!(result.curves, edits);
    assert!(
        result
            .report
            .paths
            .iter()
            .all(|p| p.status == Status::Ambiguous)
    );
    assert!(result.report.scene.is_none());
    let json = serde_json::to_value(&result.report).unwrap();
    assert!(json["scene"].is_null());
    assert_eq!(json["conflicts"][0]["reason"], "UNRESOLVED_CONTACT");
    assert_eq!(json["recovered"], 0);
}

#[test]
fn reject_scale_shear_and_reflection_of_asymmetric_paths() {
    let source = [Curve::Polyline(vec![P(0., 0.), P(1., 2.), P(4., 0.)])];
    let certified = export(&source);
    for (scale, shear) in [(1.01, 0.), (1., 0.1), (-1., 0.)] {
        let edits = [Curve::Polyline(
            certified.polylines[0]
                .iter()
                .map(|p| P(scale * p.x + shear * p.y, p.y))
                .collect(),
        )];
        let result = restored(&source, &edits, &certified.certificate);
        assert_eq!(result.curves, edits);
        assert_eq!(result.report.recovered, 0);
    }
}

#[test]
fn reject_malformed_untrusted_operands_and_budget_overflow() {
    let source = [arch()];
    let certified = export(&source);
    let proof = &certified.certificate;
    for edited in [
        arch(),
        Curve::Polyline(Vec::new()),
        Curve::Line([P(0., 0.); 2]),
        Curve::Line([P(0., 0.), P(f64::INFINITY, 1.)]),
    ] {
        assert_eq!(
            restore(&source, &[edited], proof, POLICY),
            Err(Error::InvalidEdit(0))
        );
    }
    let points = vec![P(0., 0.); MAX_EDGES + 2];
    assert!(matches!(
        restore(&source, &[Curve::Polyline(points)], proof, POLICY),
        Err(Error::Limit(_))
    ));
    assert!(matches!(
        restore(&source, &vec![arch(); MAX_PATHS + 1], proof, POLICY),
        Err(Error::Limit(_))
    ));
    let mut altered = proof.clone();
    altered.paths[0].ends[0] = 0;
    assert!(restore(&source, &[], &altered, POLICY).is_err());
    assert!(
        restore(
            &source,
            &[],
            proof,
            Options {
                max_error: 1.,
                ..POLICY
            }
        )
        .is_err()
    );
    assert!(restore(&[Curve::Line([P(1., 2.), P(3., 4.)])], &[], proof, POLICY).is_err());
}

fn rational(case: usize) -> Curve {
    Curve::Spline(NurbsCurve {
        degree: 2,
        control_points: vec![P(0., 0.), P(1.5, 2. + case as f64 / 100.), P(4., 0.)],
        weights: vec![1., 0.75 + case as f64 / 200., 1.],
        knots: vec![0., 0., 0., 1., 1., 1.],
        periodic: false,
    })
}

#[test]
fn a_single_ulp_after_a_quarter_turn_cannot_be_absorbed_by_rotation() {
    let source = [rational(0)];
    let certified = export(&source);
    let placement = Placement {
        cos: 0.,
        sin: -1.,
        translation: P(17.75, -8.875),
        reversed: true,
    };
    let mut path = placement.placed(&certified.polylines[0]);
    path[6].y = path[6].y.next_up();
    let edited = [Curve::Polyline(path)];
    let result = restored(&source, &edited, &certified.certificate);
    assert_eq!(result.report.recovered, 0);
    assert_eq!(result.curves, edited);
}

#[test]
#[ignore = "100,000 synthetic reconstructions, run with --release --include-ignored"]
fn one_hundred_thousand_edited_rational_paths() {
    for case in 0..100 {
        let source = [rational(case)];
        let certified = export(&source);
        let points = &certified.polylines[0];
        for j in 0..500 {
            let (cos, sin) = [(1., 0.), (0., 1.), (-1., 0.), (0., -1.)][j % 4];
            let m = Placement {
                cos,
                sin,
                reversed: j % 8 >= 4,
                translation: P(j as f64 / 4., -(j as f64) / 8.),
            };
            let mut path = m.placed(points);
            let clean = [Curve::Polyline(path.clone())];
            let result = restore(&source, &clean, &certified.certificate, POLICY).unwrap();
            assert_eq!(result.report.recovered, 1, "case {case}, placement {j}");
            assert_eq!(result.report.paths[0].placement, Some(m));
            let i = 1 + (j / 2) % (path.len() - 2);
            if j % 2 == 0 {
                path[i].x += POLICY.grid;
            } else {
                path[i].y = path[i].y.next_up();
            }
            let edited = [Curve::Polyline(path)];
            let result = restore(&source, &edited, &certified.certificate, POLICY).unwrap();
            assert_eq!(
                result.report.recovered, 0,
                "case {case}, edit {j}, vertex {i}"
            );
            assert_eq!(result.curves, edited);
        }
    }
}

#[test]
fn symmetric_trace_requires_identical_reconstruction_or_one_common_frame() {
    let line = Curve::Line([P(0., 4.004), P(4., 4.004)]);
    let single = [line.clone()];
    let moved = Curve::Line([P(11., 14.), P(15., 14.)]);
    let edits = [moved.clone()];
    let result = restored(&single, &edits, &export(&single).certificate);
    assert_eq!(result.curves, edits);
    assert_eq!(result.report.paths[0].status, Status::Ambiguous);

    let source = [line, rational(0)];
    let certified = export(&source);
    let m = Placement {
        cos: 1.,
        sin: 0.,
        translation: P(11., 10.),
        reversed: true,
    };
    let edits = [moved, Curve::Polyline(m.placed(&certified.polylines[1]))];
    let result = restored(&source, &edits, &certified.certificate);
    assert_eq!(result.report.recovered, 2);
    assert_eq!(
        result.curves[0],
        Curve::Line([P(11., 4.004 + 10.), P(15., 4.004 + 10.)])
    );
    assert_eq!(result.report.paths[1].placement, Some(m));
}

#[test]
fn full_path_limit_of_moved_segments_fits_the_matching_budget() {
    let policy = Options { grid: 1., ..POLICY };
    let paths = |shift: f64| {
        (1..=MAX_PATHS)
            .map(|i| Curve::Line([P(shift, i as f64), P(shift + i as f64, i as f64)]))
            .collect::<Vec<_>>()
    };
    let source = paths(0.);
    let edited = paths(10.);
    let proof = certify(&source, policy).unwrap().certificate;
    let result = restore(&source, &edited, &proof, policy).unwrap();
    assert_eq!(result.report.recovered, MAX_PATHS);
    assert_eq!(result.curves, edited);
}

#[test]
fn oblique_rotations_with_and_without_translation() {
    let source = [rational(0)];
    let certified = export(&source);
    let points = &certified.polylines[0];
    for i in 1..=90 {
        let (sin, cos) = (i as f64 * 0.067).sin_cos();
        let translation = if i % 2 == 0 { P(17., -19.) } else { P(0., 0.) };
        let m = Placement {
            cos,
            sin,
            translation,
            reversed: false,
        };
        let clean = m.placed(points);
        let result = restored(
            &source,
            &[Curve::Polyline(clean.clone())],
            &certified.certificate,
        );
        if i % 2 == 1 {
            assert_eq!(result.report.recovered, 1, "angle {i}");
        } else if result.report.recovered == 0 {
            assert_eq!(
                result.report.paths[0].status,
                Status::Ambiguous,
                "angle {i}"
            );
            assert_eq!(result.curves, [Curve::Polyline(clean.clone())]);
        }
        for j in 0..clean.len() {
            for axis in [0, 1] {
                let mut changed = clean.clone();
                let v = if axis == 0 {
                    &mut changed[j].x
                } else {
                    &mut changed[j].y
                };
                *v = v.next_up();
                let edited = [Curve::Polyline(changed)];
                let result = restored(&source, &edited, &certified.certificate);
                assert_eq!(
                    result.report.recovered, 0,
                    "angle {i} vertex {j}, axis {axis}, expected {m:?}, found {:?}",
                    result.report.paths[0]
                );
                assert_eq!(result.curves, edited);
            }
        }
    }
}
