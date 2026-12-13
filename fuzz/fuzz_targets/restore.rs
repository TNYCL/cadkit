#![no_main]
//! Exercise real proof replay, edited paths, joins and conservative fallback.

use std::sync::OnceLock;

use cadkit_certified::{Approximation, Curve, NurbsCurve, Options, Point2, certify};
use cadkit_restore::restore;
use libfuzzer_sys::fuzz_target;

const POLICY: Options = Options {
    grid: 0.01,
    max_error: 0.01,
    max_crossing_shift: None,
    refinements: 2,
};

fn fixture() -> Option<([Curve; 2], Approximation)> {
    let p = Point2::new;
    let source = [
        Curve::Spline(NurbsCurve {
            degree: 2,
            control_points: vec![p(0., 0.), p(1., 2.), p(4., 0.)],
            knots: vec![0., 0., 0., 1., 1., 1.],
            weights: vec![1., 0.75, 1.],
            periodic: false,
        }),
        Curve::Line([p(0., 0.503), p(4., 0.503)]),
    ];
    let export = certify(&source, POLICY).ok()?;
    Some((source, export))
}

fuzz_target!(|data: &[u8]| {
    static FIXTURE: OnceLock<Option<([Curve; 2], Approximation)>> = OnceLock::new();
    let Some((source, export)) = FIXTURE.get_or_init(fixture) else {
        return;
    };
    let mut paths = export.polylines.clone();
    let mut proof = export.certificate.clone();
    for &[op, a, b, c] in data.as_chunks::<4>().0.iter().take(32) {
        let index = usize::from(a) % paths.len().max(1);
        let Some(path) = paths.get_mut(index) else {
            break;
        };
        let i = usize::from(b) % path.len().max(1);
        match op % 11 {
            0 => path.reverse(),
            1 => {
                if let Some(p) = path.get_mut(i) {
                    p.x = f64::from_bits(p.x.to_bits() ^ (1_u64 << (c % 64)));
                }
            }
            2 => {
                for p in path {
                    *p = Point2::new(-p.y + f64::from(b), p.x - f64::from(c));
                }
            }
            3 if i > 0 && i + 1 < path.len() => {
                let tail = path.split_off(i);
                path.extend(tail.first());
                paths.push(tail);
            }
            4 => {
                let extra = path.clone();
                paths.push(extra);
            }
            5 => {
                paths.remove(index);
            }
            6 => paths.reverse(),
            7 => {
                if let Some(w) = proof.paths.get_mut(index)
                    && let Some(tick) = w.ends.get_mut(i)
                {
                    *tick ^= 1 << (c % 32);
                }
            }
            8 => {
                if let Some(p) = path.get_mut(i) {
                    p.y = p.y.next_up();
                }
            }
            9 => paths.push(vec![
                Point2::new(f64::from(b), 0.),
                Point2::new(2., f64::from(c)),
            ]),
            _ => {
                if i < path.len() {
                    path.remove(i);
                }
            }
        }
    }
    let edited: Vec<_> = paths.into_iter().map(Curve::Polyline).collect();
    if let Ok(result) = restore(source, &edited, &proof, POLICY) {
        assert_eq!(result.curves.len(), result.origins.len());
        if result.report.scene.is_none() || result.report.recovered == 0 {
            assert_eq!(result.curves, edited);
        }
        let mut seen = vec![false; edited.len()];
        for row in &result.report.paths {
            for &i in &row.edited {
                if let Some(taken) = seen.get_mut(i) {
                    assert!(!*taken);
                    *taken = true;
                }
            }
            if row.placement.is_none() {
                assert_eq!(row.edited.len(), row.output.len());
                for &out in &row.output {
                    assert_eq!(
                        result.curves.get(out),
                        result.origins.get(out).and_then(|&i| edited.get(i))
                    );
                }
            }
        }
        assert!(seen.into_iter().all(|v| v));
    }
});
