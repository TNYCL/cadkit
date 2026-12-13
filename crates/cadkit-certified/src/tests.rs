use super::*;

const POLICY: Options = Options {
    max_error: 0.01,
    max_crossing_shift: None,
    grid: 0.01,
    refinements: 3,
};
const P: fn(f64, f64) -> Point2 = Point2::new;

fn arch(a: f64, b: f64, y: f64) -> Vec<Curve> {
    vec![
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
        }),
        Curve::Line([P(0., y), P(100., y)]),
    ]
}

fn checked(source: &[Curve], policy: Options) -> Approximation {
    let result = certify(source, policy).unwrap();
    let bytes = serde_json::to_vec(&result.certificate).unwrap();
    let proof = serde_json::from_slice(&bytes).unwrap();
    verify(source, &result.polylines, &proof, policy).unwrap();
    assert_eq!(proof, result.certificate);
    assert!(proof.error_bound <= policy.max_error);
    result
}

#[test]
fn compressed_knots_preserve_both_crossings_and_directions() {
    let expected = checked(&arch(0.25, 0.75, 2.), POLICY);
    for (a, b) in [
        (1. / 256., 2. / 256.),
        (0.5, 0.5_f64.next_up()),
        (1e-200, 2e-200),
    ] {
        let result = checked(&arch(a, b, 2.), POLICY);
        assert_eq!(expected.polylines, result.polylines);
        let crossings = &result.certificate.crossings;
        assert_eq!(crossings.len(), 2);
        assert_eq!(
            [crossings[0].orientation, crossings[1].orientation],
            [-1, 1]
        );
        assert_eq!(result.certificate.level, 0);
    }
}

#[test]
fn near_peak_and_dyadic_roots_are_not_merged() {
    for y in [2.995, 2.25, 2.999, 1.5, 0.001] {
        let output = checked(&arch(0.25, 0.75, y), POLICY);
        assert_eq!(output.certificate.crossings.len(), 2, "y={y}");
    }
}

#[test]
fn a_grid_that_collapses_a_segment_requires_refinement() {
    let line = [Curve::Line([P(0., 0.), P(0.003, 0.)])];
    let policy = Options {
        max_error: 0.0001,
        ..POLICY
    };
    assert!(
        certify(
            &line,
            Options {
                refinements: 0,
                ..policy
            }
        )
        .is_err()
    );
    let result = checked(&line, policy);
    assert_eq!(result.certificate.level, 1);
    assert_eq!(result.certificate.grid, 0.001);
}

#[test]
fn tangency_overlap_end_interior_and_triple_crossings_fail_closed() {
    let horiz = Curve::Line([P(-1., 0.), P(1., 0.)]);
    let vert = Curve::Line([P(0., -1.), P(0., 1.)]);
    for source in [
        arch(0.25, 0.75, 3.),
        vec![horiz.clone(), horiz.clone()],
        vec![horiz.clone(), Curve::Line([P(0., 0.), P(0., 1.)])],
        vec![horiz, vert, Curve::Line([P(-1., -1.), P(1., 1.)])],
    ] {
        assert!(certify(&source, POLICY).is_err());
    }
}

#[test]
fn directed_rings_shared_junctions_and_self_crossings() {
    let ring = Curve::Polyline(vec![P(0., 0.), P(1., 0.), P(1., 1.), P(0., 1.), P(0., 0.)]);
    let branch = Curve::Line([P(0., 0.), P(-1., -1.)]);
    let result = checked(&[ring, branch], POLICY);
    assert!(result.certificate.crossings.is_empty());
    let bow = Curve::Polyline(vec![P(0., 0.), P(1., 1.), P(0., 1.), P(1., 0.)]);
    let result = checked(&[bow], POLICY);
    assert_eq!(result.certificate.crossings.len(), 1);
}

#[test]
fn rational_arc_and_mixed_cubic_spline_intersect() {
    let arc = Curve::Spline(NurbsCurve {
        degree: 2,
        control_points: vec![P(1., 0.), P(1., 1.), P(0., 1.)],
        weights: vec![1., std::f64::consts::FRAC_1_SQRT_2, 1.],
        knots: vec![0., 0., 0., 1., 1., 1.],
        periodic: false,
    });
    let cubic = Curve::Spline(NurbsCurve {
        degree: 3,
        control_points: vec![P(0., 0.), P(0.3, 0.2), P(0.6, 0.6), P(0.8, 0.9), P(1., 1.2)],
        weights: vec![1., 0.75, 2., 1., 1.],
        knots: vec![0., 0., 0., 0., 0.2, 1., 1., 1., 1.],
        periodic: false,
    });
    let result = checked(&[arc, cubic], POLICY);
    assert_eq!(result.certificate.crossings.len(), 1);
}

#[test]
fn replay_rejects_changed_operands_coverage_claims_and_policy() {
    let curves = arch(0.25, 0.75, 2.);
    let mut result = checked(&curves, POLICY);
    let proof = &result.certificate;
    let mut bad = Vec::new();
    let mut changed = proof.clone();
    changed.version = 2;
    bad.push(changed);
    let mut changed = proof.clone();
    changed.paths[0].ends[1] = 0;
    bad.push(changed);
    let mut changed = proof.clone();
    changed.paths[0].ends.pop();
    changed.paths[0].vertices.pop();
    bad.push(changed);
    let mut changed = proof.clone();
    changed.paths[0].vertices[2][0] = i64::MIN;
    bad.push(changed);
    let mut changed = proof.clone();
    changed.crossings[0].orientation *= -1;
    bad.push(changed);
    let mut changed = proof.clone();
    changed.error_bound = 0.;
    bad.push(changed);
    for tampered in bad {
        assert!(verify(&curves, &result.polylines, &tampered, POLICY).is_err());
    }
    assert!(verify(&arch(0.25, 0.75, 2.001), &result.polylines, proof, POLICY).is_err());
    assert!(
        verify(
            &curves,
            &result.polylines,
            proof,
            Options {
                max_error: 0.02,
                ..POLICY
            }
        )
        .is_err()
    );
    result.polylines[0][1].y = f64::from_bits(1);
    assert!(verify(&curves, &result.polylines, proof, POLICY).is_err());
}

#[test]
#[ignore = "exhaustive synthetic grid study, run in release mode"]
fn grid_study() {
    let mut levels = [0; 4];
    let mut errors = 0;
    let mut max_edges = 0;
    for height in 1..3000 {
        let y = f64::from(height) / 1000.;
        let curves = arch(1. / 256., 2. / 256., y);
        match certify(&curves, POLICY) {
            Ok(result) => {
                let proof = &result.certificate;
                verify(&curves, &result.polylines, proof, POLICY).unwrap();
                check_analytic_crossings(&result, y);
                if proof.level > 0 {
                    eprintln!("finer grid y={y}");
                }
                levels[usize::from(proof.level)] += 1;
                max_edges = max_edges.max(proof.paths[0].ends.len());
            }
            Err(error) => {
                errors += 1;
                if errors <= 8 {
                    eprintln!("y={y}, {error}");
                }
            }
        }
    }
    eprintln!("Grid counts {levels:?}, unresolved {errors}, maximum spline edges {max_edges}");
    assert_eq!(errors, 0);
    assert_eq!(levels, [2999, 0, 0, 0]);
}

#[test]
#[ignore = "exhaustive synthetic knot study, run in release mode"]
fn knot_study() {
    let expected = checked(&arch(0.25, 0.75, 2.), POLICY);
    let mut cases = 0;
    for i in 1..255 {
        for j in i + 1..256 {
            let curves = arch(f64::from(i) / 256., f64::from(j) / 256., 2.);
            let result = certify(&curves, POLICY).unwrap();
            verify(&curves, &result.polylines, &result.certificate, POLICY).unwrap();
            assert_eq!(result.polylines, expected.polylines);
            assert_eq!(result.certificate.crossings, expected.certificate.crossings);
            cases += 1;
        }
    }
    assert_eq!(cases, 32_385);
}

fn check_analytic_crossings(result: &Approximation, height: f64) {
    let [left, right] = [
        50. - ((3. - height) / 0.03).sqrt(),
        50. + ((3. - height) / 0.03).sqrt(),
    ];
    let guide_y = result.polylines[1][0].y;
    let mut actual = result.polylines[0].windows(2).filter_map(|s| {
        let (a, b) = (s[0], s[1]);
        ((a.y - guide_y) * (b.y - guide_y) < 0.).then(|| {
            let t = (guide_y - a.y) / (b.y - a.y);
            P(a.x + t * (b.x - a.x), guide_y)
        })
    });
    assert_eq!(result.certificate.crossings.len(), 2);
    for (crossing, x) in result.certificate.crossings.iter().zip([left, right]) {
        let original = P(x, height);
        let target = actual.next().unwrap();
        assert!(crossing.enclosure.contains(original), "h={height}, x={x}");
        assert!(crossing.enclosure.contains(target));
        assert!(original.distance(target) <= crossing.shift_bound);
    }
    assert!(actual.next().is_none());
}

#[test]
fn displacement_is_separate_from_geometric_deviation() {
    let curves = arch(0.25, 0.75, 2.995);
    let loose = checked(&curves, POLICY);
    check_analytic_crossings(&loose, 2.995);
    assert!(loose.certificate.crossings[0].shift_bound > POLICY.max_error);
    let policy = Options {
        max_crossing_shift: Some(0.001),
        ..POLICY
    };
    let strict = checked(&curves, policy);
    check_analytic_crossings(&strict, 2.995);
    assert!(
        strict
            .certificate
            .crossings
            .iter()
            .all(|c| c.shift_bound <= 0.001)
    );
    let mut forged = loose.certificate;
    forged.max_crossing_shift = policy.max_crossing_shift;
    assert!(matches!(
        verify(&curves, &loose.polylines, &forged, policy),
        Err(Error::CrossingShift(..))
    ));
}

#[test]
fn malformed_sources_and_limits_are_errors() {
    for value in [0., -1., f64::NAN, f64::INFINITY] {
        assert_eq!(
            certify(
                &[],
                Options {
                    grid: value,
                    ..POLICY
                }
            ),
            Err(Error::InvalidPolicy)
        );
        assert_eq!(
            certify(
                &[],
                Options {
                    max_error: value,
                    ..POLICY
                }
            ),
            Err(Error::InvalidPolicy)
        );
        assert_eq!(
            certify(
                &[],
                Options {
                    max_crossing_shift: Some(value),
                    ..POLICY
                }
            ),
            Err(Error::InvalidPolicy)
        );
    }
    for (a, b) in [(0.1, 0.1), (0., 0.5), (0.5, 0.1), (0.5, f64::NAN)] {
        assert_eq!(
            certify(&arch(a, b, 1.), POLICY),
            Err(Error::InvalidCurve(0))
        );
    }
    let line = Curve::Line([P(1., 0.), P(0., 1.)]);
    assert!(matches!(
        certify(&vec![line.clone(); MAX_PATHS + 1], POLICY),
        Err(Error::Limit(_))
    ));
    let big = Curve::Polyline(vec![P(0., 0.); MAX_EDGES + 1]);
    assert!(matches!(certify(&[big], POLICY), Err(Error::Limit(_))));
    let invalid = Curve::Line([P(f64::NAN, 0.), P(0., 1.)]);
    assert_eq!(certify(&[invalid], POLICY), Err(Error::InvalidCurve(0)));
    assert!(
        certify(
            &[Curve::Line([
                P(f64::MAX, f64::MAX),
                P(-f64::MAX, -f64::MAX)
            ])],
            POLICY
        )
        .is_err()
    );
    let mut source = arch(0.25, 0.75, 1.);
    let Curve::Spline(spline) = &mut source[0] else {
        panic!()
    };
    spline.weights[2] = 0.;
    assert_eq!(certify(&source, POLICY), Err(Error::InvalidCurve(0)));
    let mut budget = Budget(1);
    assert_eq!(budget.spend(2), Err(Error::Limit("work")));
}

#[test]
fn independent_point_evaluation_respects_the_reported_bound() {
    use cadkit_geom::GeometryTolerance;
    for weights in [vec![1.; 6], vec![0.5, 1., 2., 0.4, 0.8, 1.]] {
        let spline = NurbsCurve {
            degree: 3,
            control_points: vec![
                P(-4., 1.),
                P(-2., 3.),
                P(-1., -5.),
                P(1., 4.),
                P(2., -1.),
                P(4., 0.),
            ],
            weights,
            knots: vec![0., 0., 0., 0., 0.25, 0.625, 1., 1., 1., 1.],
            periodic: false,
        };
        let result = checked(&[Curve::Spline(spline.clone())], POLICY);
        for sample in 0..=512 {
            let p = spline
                .point_at(f64::from(sample) / 512., &GeometryTolerance::default())
                .unwrap();
            let distance = result.polylines[0]
                .windows(2)
                .map(|s| {
                    let v = s[0].vector_to(s[1]);
                    let t = (s[0].vector_to(p).dot(v) / v.dot(v)).clamp(0., 1.);
                    p.distance(s[0].lerp(s[1], t))
                })
                .fold(f64::INFINITY, f64::min);
            assert!(distance <= result.certificate.error_bound);
        }
    }
}

#[test]
fn sweep_uses_the_sparse_axis_for_parallel_paths() {
    for vertical in [true, false] {
        let lines = (0..MAX_PATHS)
            .map(|i| {
                let a = i as f64;
                if vertical {
                    Curve::Line([P(a, 0.), P(a, 10.)])
                } else {
                    Curve::Line([P(0., a), P(10., a)])
                }
            })
            .collect::<Vec<_>>();
        let result = certify(&lines, POLICY).unwrap();
        assert!(result.certificate.crossings.is_empty());
        verify(&lines, &result.polylines, &result.certificate, POLICY).unwrap();
    }
}

#[test]
fn replay_rejects_an_added_crossing_even_when_the_vertices_and_budget_match() {
    let source = [
        Curve::Line([P(-1., 0.), P(1., 0.)]),
        Curve::Line([P(0., 0.01), P(0., 1.)]),
    ];
    let policy = Options {
        max_error: 0.1,
        ..POLICY
    };
    let mut result = checked(&source, policy);
    assert!(result.certificate.crossings.is_empty());
    result.polylines[1][0].y = -0.01;
    result.certificate.paths[1].vertices[0][1] = -1;
    assert!(matches!(
        verify(&source, &result.polylines, &result.certificate, policy),
        Err(Error::Unresolved(..))
    ));
}

#[test]
fn preserving_pairwise_counts_and_signs_cannot_hide_an_order_swap() {
    let source = [
        Curve::Line([P(-1., 0.), P(1., 0.)]),
        Curve::Line([P(0., -1.), P(0., 1.)]),
        Curve::Line([P(-1., -0.95), P(1., 1.05)]),
    ];
    let policy = Options {
        max_error: 0.2,
        ..POLICY
    };
    let mut result = checked(&source, policy);
    assert_eq!(result.certificate.crossings.len(), 3);
    result.polylines[2] = vec![P(-1., -1.05), P(1., 0.95)];
    result.certificate.paths[2].vertices = vec![[-100, -105], [100, 95]];
    assert_eq!(
        verify(&source, &result.polylines, &result.certificate, policy),
        Err(Error::Mismatch("output vertex"))
    );
    // 95 × 0,01 ile doğrudan yazılan 0,95 farklı binary64 değerleridir.
    result.polylines[2][1].y = 95. * policy.grid;
    assert!(matches!(
        verify(&source, &result.polylines, &result.certificate, policy),
        Err(Error::Unresolved(..))
    ));
}

#[test]
fn truncated_and_mutated_json_witnesses_are_safe_to_replay() {
    let curves = arch(0.25, 0.75, 2.);
    let result = checked(&curves, POLICY);
    let mut json = serde_json::to_vec(&result.certificate).unwrap();
    for index in 0..json.len() {
        assert!(serde_json::from_slice::<Certificate>(&json[..index]).is_err());
        let flip = 1 << (index % 8);
        json[index] ^= flip;
        if let Ok(proof) = serde_json::from_slice::<Certificate>(&json) {
            let _ = verify(&curves, &result.polylines, &proof, POLICY);
        }
        json[index] ^= flip;
    }
}

#[test]
fn reconstructed_grid_requires_verified_operands_and_bounded_counts() {
    let source = arch(0.25, 0.75, 2.);
    let result = checked(&source, POLICY);
    let mut proof = result.certificate.clone();
    assert_eq!(
        verified_vertices(&source, &proof, POLICY).unwrap(),
        result.polylines
    );
    proof.crossings.clear();
    assert!(verified_vertices(&source, &proof, POLICY).is_err());
    proof = result.certificate.clone();
    proof.paths[0].vertices.pop();
    assert!(verified_vertices(&source, &proof, POLICY).is_err());
    proof.paths[0].ends = vec![SPAN_END; MAX_EDGES + 1];
    assert_eq!(
        verified_vertices(&source, &proof, POLICY),
        Err(Error::Limit("edges"))
    );
    proof = result.certificate;
    proof.paths[0].vertices[0][0] = i64::MAX;
    assert_eq!(
        verified_vertices(&source, &proof, POLICY),
        Err(Error::Numeric)
    );
}

#[test]
fn arbitrary_frame_correspondence_rechecks_each_claim() {
    let source = [
        Curve::Line([P(0., 0.), P(4., 0.)]),
        Curve::Line([P(2., -1.), P(2., 1.)]),
    ];
    let horizontal = [P(0., 0.0045), P(4., 0.0045)];
    let vertical = [P(2., -1.), P(2., 1.)];
    let mut targets = [
        Correspondence {
            vertices: &horizontal,
            ends: &[SPAN_END],
        },
        Correspondence {
            vertices: &vertical,
            ends: &[SPAN_END],
        },
    ];
    let report = check_correspondence(&source, &targets, 0.01, Some(0.01)).unwrap();
    assert!(report.error_bound >= 0.0045);
    assert_eq!(report.crossings.len(), 1);
    assert!(matches!(
        check_correspondence(&source, &targets, 0.01, Some(0.001)),
        Err(Error::CrossingShift(..))
    ));
    assert!(matches!(
        check_correspondence(&source, &targets, 0.001, None),
        Err(Error::Deviation(_))
    ));
    assert_eq!(
        check_correspondence(&source, &targets, f64::NAN, None),
        Err(Error::InvalidPolicy)
    );
    assert_eq!(
        check_correspondence(&source, &targets, 1., Some(0.)),
        Err(Error::InvalidPolicy)
    );
    assert!(check_correspondence(&source, &targets[..1], 1., None).is_err());
    targets[0].ends = &[SPAN_END - 1];
    assert!(check_correspondence(&source, &targets, 1., None).is_err());
    targets[0].ends = &[SPAN_END];
    let invalid = [P(0., 0.), P(4., f64::INFINITY)];
    targets[0].vertices = &invalid;
    assert_eq!(
        check_correspondence(&source, &targets, 1., None),
        Err(Error::Numeric)
    );
}
