#![no_main]
//! Exercise the JSON boundary and replay mutated witnesses against fixed trusted operands.

use std::sync::OnceLock;

use cadkit_certified::{Certificate, Curve, NurbsCurve, Options, Point2, certify, verify};
use libfuzzer_sys::fuzz_target;

const POLICY: Options = Options {
    grid: 0.01,
    max_error: 0.01,
    max_crossing_shift: None,
    refinements: 0,
};

struct Fixture {
    source: [Curve; 2],
    output: Vec<Vec<Point2>>,
    bytes: Vec<u8>,
}

fn fixture() -> Option<Fixture> {
    let p = Point2::new;
    let source = [
        Curve::Spline(NurbsCurve {
            degree: 2,
            control_points: vec![p(0., 0.), p(1., 2.), p(2., 0.)],
            knots: vec![0., 0., 0., 1., 1., 1.],
            weights: vec![1.; 3],
            periodic: false,
        }),
        Curve::Line([p(0., 0.5), p(2., 0.5)]),
    ];
    let result = certify(&source, POLICY).ok()?;
    Some(Fixture {
        source,
        output: result.polylines,
        bytes: serde_json::to_vec(&result.certificate).ok()?,
    })
}

fuzz_target!(|data: &[u8]| {
    static FIXTURE: OnceLock<Option<Fixture>> = OnceLock::new();
    let Some(case) = FIXTURE.get_or_init(fixture) else {
        return;
    };
    if data.len() > 64 * 1024 {
        return;
    }
    let replay = |bytes| {
        if let Ok(proof) = serde_json::from_slice::<Certificate>(bytes) {
            let _ = verify(&case.source, &case.output, &proof, POLICY);
        }
    };
    replay(data);
    // Rastgele baytlarla geçerli bir JSON belgesine yakın örnekler de üret.
    let mut bytes = case.bytes.clone();
    let (edits, rest) = data.as_chunks::<3>();
    for &[hi, lo, mask] in edits.iter().take(128) {
        let offset = usize::from(u16::from_be_bytes([hi, lo])) % bytes.len();
        if let Some(byte) = bytes.get_mut(offset) {
            *byte ^= mask;
        }
    }
    if let [hi, lo] = rest {
        bytes.truncate(usize::from(u16::from_be_bytes([*hi, *lo])) % bytes.len());
    }
    replay(&bytes);
});
