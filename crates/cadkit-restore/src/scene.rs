//! Build a replacement only when the complete edited scene admits the correspondence.

use cadkit_certified::{Correspondence, Error as CheckError, SPAN_END, check_correspondence};

use crate::{
    Certificate, Conflict, Curve, Error, Options, PathReport, Placement, Point2, Reason, Report,
    Restoration, Result, SceneCheck, Status, at, at_mut, straight,
};

pub(crate) fn placed(curve: &Curve, m: Placement) -> Curve {
    match curve {
        Curve::Line(p) => {
            let mut points = p.map(|q| m.apply(q));
            if m.reversed {
                points.reverse();
            }
            Curve::Line(points)
        }
        Curve::Polyline(points) => Curve::Polyline(m.placed(points)),
        Curve::Spline(spline) => {
            let mut out = spline.clone();
            out.control_points = m.placed(&spline.control_points);
            if m.reversed {
                out.weights.reverse();
                // u -> -u dönüşümü, 1-u çıkarımında kaybolabilecek dar aralıkları korur.
                out.knots = spline.knots.iter().rev().map(|u| -u).collect();
            }
            Curve::Spline(out)
        }
    }
}

fn partition(ends: &[u32], reversed: bool) -> Vec<u32> {
    if !reversed {
        return ends.to_vec();
    }
    let mut start = 0;
    let mut result = Vec::with_capacity(ends.len());
    for &end in ends {
        result.push(SPAN_END - start);
        start = if end == SPAN_END { 0 } else { end };
    }
    result.reverse();
    result
}

struct Scene {
    curves: Vec<Curve>,
    origins: Vec<usize>,
    owners: Vec<usize>,
    targets: Vec<(Vec<Point2>, Vec<u32>)>,
}

impl Scene {
    fn build(
        source: &[Curve],
        edited: &[Curve],
        proof: &Certificate,
        grid: &[Vec<Point2>],
        rows: &mut [PathReport],
    ) -> Result<Self> {
        let mut order = Vec::new();
        for (owner, row) in rows.iter_mut().enumerate() {
            row.output.clear();
            if row.placement.is_some() {
                let slot = *row.edited.iter().min().ok_or(Error::Mapping)?;
                order.push((slot, owner));
            } else {
                order.extend(row.edited.iter().map(|&slot| (slot, owner)));
            }
        }
        order.sort_unstable();
        let mut scene = Self {
            curves: Vec::new(),
            origins: Vec::new(),
            owners: Vec::new(),
            targets: Vec::new(),
        };
        for (slot, owner) in order {
            let row = at_mut(rows, owner)?;
            row.output.push(scene.curves.len());
            scene.owners.push(owner);
            scene.origins.push(slot);
            if let Some(m) = row.placement {
                let i = row.source.ok_or(Error::Mapping)?;
                scene.curves.push(placed(at(source, i)?, m));
                // Eşleştirici, yeniden bölünen izlerin tam olarak eşit olduğunu denetledi.
                scene.targets.push((
                    m.placed(at(grid, i)?),
                    partition(&at(&proof.paths, i)?.ends, m.reversed),
                ));
            } else {
                let curve = at(edited, slot)?;
                let p = straight(curve, slot)?;
                scene.curves.push(curve.clone());
                scene
                    .targets
                    .push((p.to_vec(), vec![SPAN_END; p.len() - 1]));
            }
        }
        Ok(scene)
    }

    fn check(&self, policy: Options) -> cadkit_certified::Result<SceneCheck> {
        if self.curves.is_empty() {
            return Ok(SceneCheck {
                error_bound: 0.,
                crossings: 0,
                crossing_shift_bound: 0.,
            });
        }
        let targets: Vec<_> = self
            .targets
            .iter()
            .map(|(vertices, ends)| Correspondence { vertices, ends })
            .collect();
        let report = check_correspondence(
            &self.curves,
            &targets,
            policy.max_error,
            policy.max_crossing_shift,
        )?;
        Ok(SceneCheck {
            error_bound: report.error_bound,
            crossings: report.crossings.len(),
            crossing_shift_bound: report
                .crossings
                .iter()
                .map(|c| c.shift_bound)
                .fold(0., f64::max),
        })
    }

    fn finish(
        self,
        paths: Vec<PathReport>,
        scene: Option<SceneCheck>,
        conflicts: Vec<Conflict>,
    ) -> Restoration {
        let recovered = paths.iter().filter(|r| r.placement.is_some()).count();
        Restoration {
            curves: self.curves,
            origins: self.origins,
            report: Report {
                paths,
                recovered,
                scene,
                conflicts,
            },
        }
    }
}

fn withdraw(row: &mut PathReport) -> bool {
    if row.placement.take().is_none() {
        return false;
    }
    row.status = Status::Unproven;
    true
}

pub(crate) fn validate(
    source: &[Curve],
    edited: &[Curve],
    proof: &Certificate,
    grid: &[Vec<Point2>],
    mut rows: Vec<PathReport>,
    policy: Options,
) -> Result<Restoration> {
    // Sadece çatışan önerileri geri çek. Deneme sınırında kalan tüm önerileri geri çek.
    let mut conflicts = Vec::new();
    for attempt in 0..16 {
        let scene = Scene::build(source, edited, proof, grid, &mut rows)?;
        let (reason, affected) = match scene.check(policy) {
            Ok(check) => return Ok(scene.finish(rows, Some(check), conflicts)),
            Err(CheckError::Unresolved(a, b)) => (Reason::UnresolvedContact, vec![a.path, b.path]),
            Err(CheckError::CrossingShift(a, b)) => (Reason::CrossingShift, vec![a.path, b.path]),
            Err(CheckError::Deviation(a)) => (Reason::Deviation, vec![a.path]),
            Err(CheckError::InvalidCurve(i)) => (Reason::InvalidCurve, vec![i]),
            Err(CheckError::Limit(_)) => (Reason::Limit, Vec::new()),
            Err(_) => (Reason::Inconclusive, Vec::new()),
        };
        let mut changed = false;
        let mut involved = Vec::new();
        for i in affected {
            let row = at_mut(&mut rows, *at(&scene.owners, i)?)?;
            if withdraw(row) {
                changed = true;
                involved.extend_from_slice(&row.edited);
            } else {
                involved.push(*at(&scene.origins, i)?);
            }
        }
        involved.sort_unstable();
        involved.dedup();
        conflicts.push(Conflict {
            reason,
            edited: involved,
        });
        if !changed {
            break;
        }
        if attempt == 15 {
            conflicts.push(Conflict {
                reason: Reason::Limit,
                edited: Vec::new(),
            });
        }
    }
    for row in &mut rows {
        withdraw(row);
    }
    let scene = Scene::build(source, edited, proof, grid, &mut rows)?;
    Ok(scene.finish(rows, None, conflicts))
}
