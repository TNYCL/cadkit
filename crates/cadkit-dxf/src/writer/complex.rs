//! Complex chains and shapes (DGN types 12 / 14) as one bulged vertex list.
//!
//! The DGN reader keeps every child with its own geometry: arcs are stored counter-clockwise
//! about their normal, so a clockwise arc arrives reversed. Traversal direction is therefore
//! inferred from which endpoint meets the running end of the chain.

use std::f64::consts::{PI, TAU};

use cadkit_core::geom_ops::{arbitrary_axes, ccw_sweep};
use cadkit_core::{Entity, EntityKind, GroupKind, Point3, Vec3, Vertex};

use super::entities::same_z;
use crate::ocs::Ocs;

/// A complex chain or shape as one vertex list; bulges are counter-clockwise about `normal`.
pub(crate) struct ChainedLoop {
    pub vertices: Vec<Vertex>,
    pub closed: bool,
    pub normal: Vec3,
}

/// One child as an open path (the last vertex carries no segment). `normal` is set when a
/// segment is bulged: its bulges are counter-clockwise about it.
struct Piece {
    verts: Vec<Vertex>,
    normal: Option<Vec3>,
}

pub(crate) fn chain_complex(e: &Entity) -> Option<ChainedLoop> {
    let EntityKind::Group {
        group_kind,
        children,
        ..
    } = &e.kind
    else {
        return None;
    };
    let closed = match group_kind {
        GroupKind::ComplexShape => true,
        GroupKind::ComplexChain => false,
        _ => return None,
    };
    chain(children, closed, false)
}

/// MicroStation fills a complex shape whose parts do not meet with straight segments
/// across the gaps, so its fill boundary joins parts at any distance.
pub(crate) fn fill_loop(children: &[Entity]) -> Option<ChainedLoop> {
    chain(children, true, true)
}

fn chain(children: &[Entity], closed: bool, join_gaps: bool) -> Option<ChainedLoop> {
    let mut pieces = Vec::new();
    collect(children, &mut pieces, 0)?;
    let points = || {
        pieces
            .iter()
            .flat_map(|p| p.verts.iter().map(|v| v.position))
    };
    if !points().all(|p| p.is_finite()) {
        return None;
    }
    // Only round-off at the two endpoints can close a joint. A long unrelated
    // segment must never enlarge the tolerance of a cadastral boundary.
    pieces.retain(|p| match p.verts.first() {
        Some(f) => p.verts.iter().any(|v| v.position != f.position),
        None => false,
    });

    let normal = plane(&mut pieces)?;
    let mut rest = pieces.into_iter();
    let mut path = rest.next()?.verts;
    let mut rest = rest.peekable();
    if let (Some(next), Some(start), Some(end)) = (rest.peek(), path.first(), path.last()) {
        let gap = |p: Point3| near_end(&next.verts, p);
        if gap(start.position) < gap(end.position) {
            path = reversed(&path);
        }
    }
    for piece in rest {
        let end = path.last()?.position;
        let (first, last) = (piece.verts.first()?, piece.verts.last()?);
        let (to_first, to_last) = (
            end.distance_to(first.position),
            end.distance_to(last.position),
        );
        let nearest = if to_first <= to_last {
            first.position
        } else {
            last.position
        };
        let meets = coincident(end, nearest);
        if !meets && !join_gaps {
            return None;
        }
        let verts = if to_first <= to_last {
            piece.verts
        } else {
            reversed(&piece.verts)
        };
        if !meets {
            path.extend(verts);
        } else {
            append(&mut path, verts);
        }
    }
    if closed {
        let meets = coincident(path.first()?.position, path.last()?.position);
        if !meets && !join_gaps {
            return None;
        }
        if meets {
            path.pop();
        }
    }
    (path.len() >= 2).then_some(ChainedLoop {
        vertices: path,
        closed,
        normal,
    })
}

fn collect(children: &[Entity], pieces: &mut Vec<Piece>, depth: u32) -> Option<()> {
    if depth >= 64 {
        return None;
    }
    for c in children {
        match &c.kind {
            EntityKind::Point { .. } => {}
            EntityKind::Line { start, end } => pieces.push(Piece {
                verts: vec![Vertex::at(*start), Vertex::at(*end)],
                normal: None,
            }),
            EntityKind::Polyline {
                vertices,
                closed,
                normal,
            } => {
                let mut verts = vertices.clone();
                match (closed, verts.first().copied()) {
                    (true, Some(f)) => verts.push(Vertex::at(f.position)),
                    _ => {
                        if let Some(l) = verts.last_mut() {
                            *l = Vertex::at(l.position);
                        }
                    }
                }
                let bulged = verts.iter().any(|v| v.bulge != 0.0);
                pieces.push(Piece {
                    verts,
                    normal: bulged.then_some(*normal),
                });
            }
            EntityKind::Arc {
                center,
                radius,
                start_angle,
                end_angle,
                normal,
            } => {
                let (ax, ay, az) = arbitrary_axes(*normal);
                let sweep = ccw_sweep(*start_angle, *end_angle);
                pieces.push(arc(*center, *radius, ax, ay, az, *start_angle, sweep));
            }
            EntityKind::Ellipse {
                center,
                major_axis,
                ratio,
                start_param,
                end_param,
                normal,
            } => {
                if ratio.is_nan() || (ratio - 1.0).abs() > 1e-9 {
                    return None;
                }
                let radius = major_axis.length();
                let n = normal.normalized()?;
                let u = major_axis.normalized()?;
                let mut sweep = end_param - start_param;
                if sweep <= 0.0 {
                    sweep += TAU;
                }
                let v = n.cross(u);
                pieces.push(arc(*center, radius, u, v, n, *start_param, sweep.min(TAU)));
            }
            EntityKind::Group {
                group_kind: GroupKind::ComplexChain | GroupKind::ComplexShape,
                children,
                ..
            } => collect(children, pieces, depth + 1)?,
            _ => return None,
        }
    }
    Some(())
}

fn arc(center: Point3, r: f64, u: Vec3, v: Vec3, n: Vec3, start: f64, sweep: f64) -> Piece {
    // A full turn has no single bulge (tan(pi/2)).
    let parts: u8 = if sweep > PI { 2 } else { 1 };
    let step = sweep / f64::from(parts);
    let bulge = (step / 4.0).tan();
    let verts = (0..=parts)
        .map(|i| {
            let (s, c) = (start + step * f64::from(i)).sin_cos();
            Vertex {
                bulge: if i < parts { bulge } else { 0.0 },
                ..Vertex::at(center.translated(u.scaled(r * c).plus(v.scaled(r * s))))
            }
        })
        .collect();
    Piece {
        verts,
        normal: Some(n),
    }
}

fn plane(pieces: &mut [Piece]) -> Option<Vec3> {
    let Some(n) = pieces.iter().find_map(|p| p.normal) else {
        return Some(Vec3::Z);
    };
    let n = n.normalized()?;
    let n = if n.z < 0.0 { n.scaled(-1.0) } else { n };
    let ocs = Ocs::new(n);
    let mut local = Vec::new();
    for p in pieces.iter_mut() {
        if let Some(pn) = p.normal {
            let d = pn.normalized()?.dot(n);
            if d.abs() < 1.0 - 1e-9 {
                return None;
            }
            if d < 0.0 {
                p.verts.iter_mut().for_each(|v| v.bulge = -v.bulge);
            }
        }
        local.extend(p.verts.iter().map(|v| ocs.to_local(v.position)));
    }
    // polyline() writes a bulge-less 3D polyline unless every OCS z matches.
    same_z(&local).then_some(n)
}

fn coincident(a: Point3, b: Point3) -> bool {
    let same = |x: f64, y: f64| (x - y).abs() <= 8.0 * f64::EPSILON * x.abs().max(y.abs()).max(1.0);
    same(a.x, b.x) && same(a.y, b.y) && same(a.z, b.z)
}

fn near_end(verts: &[Vertex], p: Point3) -> f64 {
    let d = |v: Option<&Vertex>| v.map_or(f64::INFINITY, |v| v.position.distance_to(p));
    d(verts.first()).min(d(verts.last()))
}

fn reversed(verts: &[Vertex]) -> Vec<Vertex> {
    let mut out: Vec<Vertex> = verts.iter().rev().map(|v| Vertex::at(v.position)).collect();
    for (o, seg) in out.iter_mut().zip(verts.iter().rev().skip(1)) {
        o.bulge = -seg.bulge;
        o.start_width = seg.end_width;
        o.end_width = seg.start_width;
    }
    out
}

fn append(path: &mut Vec<Vertex>, verts: Vec<Vertex>) {
    let mut it = verts.into_iter();
    if let (Some(last), Some(head)) = (path.last_mut(), it.next()) {
        last.bulge = head.bulge;
        last.start_width = head.start_width;
        last.end_width = head.end_width;
    }
    path.extend(it);
}
