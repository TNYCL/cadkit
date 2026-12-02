//! DGN area fill (linkage `0x0041`, resolved to `dgn.fill_rgb` by the DGN reader) as HATCH SOLID.
//!
//! MicroStation fills closed elements only: shapes (6), complex shapes (14) and full
//! ellipses (15), at any depth; an open element (a line) carrying a fill linkage is not
//! filled, nor is a component of a complex chain or shape on its own. Hole shapes
//! (`dgn.hole`) in a cell cut the cell's filled solids: one HATCH with inner loops. The
//! cell's solids and holes include those of the shared cells it places when these hold
//! holes; that HATCH comes after the rest of its space, where MicroStation draws and
//! exports it, and the placed shared cells draw no fill of their own.

use std::collections::{HashMap, HashSet};
use std::f64::consts::TAU;

use cadkit_core::{
    Block, Color, Entity, EntityKind, GroupKind, HatchEdge, HatchLoop, Point3, Transform,
    Value as MValue, Vec3, Vertex,
};

use super::Writer;
use super::complex::fill_loop;
use super::entities::Attr;
use super::out::Out;
use super::walk;

const MAX_SHARED_FILL_WORK: u64 = 5_000_000;

fn fill_color(e: &Entity) -> Option<Color> {
    if let Some(MValue::Int(rgb)) = e.props.get("dgn.fill_rgb") {
        let [0, r, g, b] = u32::try_from(*rgb).ok()?.to_be_bytes() else {
            return None;
        };
        return Some(Color::Rgb { r, g, b });
    }
    if e.props.contains_key("dgn.fill_gradient") {
        return None;
    }
    match e.props.get("dgn.fill_color") {
        Some(MValue::Int(0xffff_ffff)) => Some(Color::ByLayer),
        Some(MValue::Int(0xffff_fffe)) => Some(Color::ByBlock),
        _ => None,
    }
}

fn fillable(e: &Entity) -> bool {
    let Some(MValue::Int(t)) = e.props.get("dgn.type") else {
        return false;
    };
    match (t, &e.kind) {
        (6, EntityKind::Polyline { closed, .. }) => *closed,
        (
            14,
            EntityKind::Group {
                group_kind: GroupKind::ComplexShape,
                ..
            },
        )
        | (15, EntityKind::Circle { .. } | EntityKind::Ellipse { .. }) => true,
        _ => false,
    }
}

fn hole(e: &Entity) -> bool {
    fillable(e) && e.props.get("dgn.hole") == Some(&MValue::Bool(true))
}

fn solid_fill(e: &Entity) -> bool {
    !hole(e) && fillable(e) && fill_color(e).is_some()
}

#[derive(Clone)]
pub(crate) struct CellSymbology {
    color: Color,
    layer: Option<String>,
}

#[derive(Clone, Copy)]
pub(super) struct FillBlock<'d> {
    block: &'d Block,
    has_hole: bool,
    has_solid: bool,
}

struct Placement<'d> {
    source: FillBlock<'d>,
    tf: Transform,
    cell: CellSymbology,
    uniform: bool,
}

fn placement<'d>(blocks: &HashMap<&str, FillBlock<'d>>, c: &Entity) -> Option<Placement<'d>> {
    let EntityKind::Insert {
        block,
        position,
        scale,
        rotation,
        normal,
        columns: 1,
        rows: 1,
        ..
    } = &c.kind
    else {
        return None;
    };
    if !c.visible {
        return None;
    }
    let b = *blocks.get(block.as_str())?;
    if !b.has_hole && !b.has_solid {
        return None;
    }
    let (sx, sy) = (scale.x.abs(), scale.y.abs());
    Some(Placement {
        source: b,
        tf: Transform::from_insert(*position, *scale, *rotation, *normal, b.block.base_point),
        cell: CellSymbology {
            color: c.color,
            layer: c.layer.clone(),
        },
        uniform: (sx - sy).abs() <= 1e-9 * sx.max(sy),
    })
}

/// Shared cells (DGN type 35 instances) a cell places, when they hold holes: MicroStation
/// then fills the cell's solids and holes, its own and those of the placed shared cells, as
/// one area. A non-uniform scale would turn arcs into ellipses that no fill boundary takes,
/// so then each shared cell keeps its own fill.
fn placed_holes<'d>(
    blocks: &HashMap<&str, FillBlock<'d>>,
    children: &[Entity],
) -> Vec<Placement<'d>> {
    let placed: Vec<_> = children
        .iter()
        .filter_map(|c| placement(blocks, c))
        .collect();
    if placed.iter().all(|p| p.uniform) && placed.iter().any(|p| p.source.has_hole) {
        placed
    } else {
        Vec::new()
    }
}

fn grouped(children: &[Entity], placed: &[Placement<'_>]) -> bool {
    (children.iter().any(hole) || placed.iter().any(|p| p.source.has_hole))
        && (children.iter().any(solid_fill) || placed.iter().any(|p| p.source.has_solid))
}

/// MicroStation's export has no zero-length boundary edges; a loop that collapses below
/// 3 points is degenerate in the source and kept as is.
fn without_repeats(vertices: &[Vertex]) -> Vec<Vertex> {
    let mut out: Vec<Vertex> = Vec::with_capacity(vertices.len());
    for v in vertices {
        match out.last_mut() {
            // The zero-length edge's bulge goes; the next edge's (v's) stays.
            Some(last) if last.position == v.position => *last = *v,
            _ => out.push(*v),
        }
    }
    if out.len() > 1 && out.first().map(|v| v.position) == out.last().map(|v| v.position) {
        out.pop();
    }
    if out.len() >= 3 {
        out
    } else {
        vertices.to_vec()
    }
}

/// Boundary edge and its plane normal, turned to `z >= 0`: loop orientation is free in a
/// HATCH, and loops of a hole cell share the first one's OCS, whose bulges must not flip.
fn boundary(e: &Entity) -> Option<(HatchEdge, Vec3)> {
    let (mut edge, n) = boundary_raw(e)?;
    let n = n.normalized()?;
    // Give opposite windings the same plane orientation, including vertical planes.
    let flip = n.z < 0.0 || (n.z == 0.0 && (n.y < 0.0 || (n.y == 0.0 && n.x < 0.0)));
    let n = if flip { n.scaled(-1.0) } else { n };
    if let HatchEdge::Polyline { vertices, .. } = &mut edge {
        let first = vertices.first()?.position;
        if vertices.iter().any(|v| !on_plane(first, n, v.position)) {
            return None;
        }
        if flip {
            for v in vertices {
                v.bulge = -v.bulge;
            }
        }
    }
    Some((edge, n))
}

fn boundary_raw(e: &Entity) -> Option<(HatchEdge, Vec3)> {
    match &e.kind {
        EntityKind::Polyline {
            vertices, normal, ..
        } => {
            let vertices = without_repeats(vertices);
            let points: Vec<_> = vertices.iter().map(|v| v.position).collect();
            // Shapes come with a +Z normal; a 3D shape's own plane keeps its elevation.
            let n = if vertices.iter().any(|v| v.bulge != 0.0) {
                *normal
            } else {
                cadkit_core::polygon::normal(&points).unwrap_or(*normal)
            };
            let edge = HatchEdge::Polyline {
                vertices,
                closed: true,
            };
            (points.len() >= 3).then_some((edge, n))
        }
        EntityKind::Group { children, .. } => {
            // `dgn.stored_components`: the DGN reader's count of the components MicroStation fills.
            let kept = match e.props.get("dgn.stored_components") {
                Some(MValue::Int(n)) => usize::try_from(*n).ok().and_then(|n| children.get(..n)),
                _ => None,
            };
            fill_loop(kept.unwrap_or(children)).map(|c| {
                // An arc-less loop's chained normal is a default +Z: take its points' plane.
                let flat = c.vertices.iter().all(|v| v.bulge == 0.0);
                let points: Vec<_> = c.vertices.iter().map(|v| v.position).collect();
                let n = flat
                    .then(|| cadkit_core::polygon::normal(&points))
                    .flatten()
                    .unwrap_or(c.normal);
                let edge = HatchEdge::Polyline {
                    vertices: without_repeats(&c.vertices),
                    closed: true,
                };
                (edge, n)
            })
        }
        EntityKind::Circle {
            center,
            radius,
            normal,
        } => {
            let edge = HatchEdge::Arc {
                center: *center,
                radius: *radius,
                start_angle: 0.0,
                end_angle: TAU,
                ccw: true,
            };
            Some((edge, *normal))
        }
        EntityKind::Ellipse {
            center,
            major_axis,
            ratio,
            normal,
            ..
        } => {
            let edge = HatchEdge::Ellipse {
                center: *center,
                major_axis: *major_axis,
                ratio: *ratio,
                start_param: 0.0,
                end_param: TAU,
                ccw: true,
            };
            Some((edge, *normal))
        }
        _ => None,
    }
}

fn on_plane(origin: Point3, normal: Vec3, point: Point3) -> bool {
    let displacement = origin.vector_to(point);
    let precision = 16.0 * f64::EPSILON * displacement.length();
    displacement.dot(normal).abs() <= 1e-9 + precision
}

fn boundary_origin(edge: &HatchEdge) -> Option<Point3> {
    match edge {
        HatchEdge::Polyline { vertices, .. } => vertices.first().map(|v| v.position),
        HatchEdge::Arc { center, .. } | HatchEdge::Ellipse { center, .. } => Some(*center),
        _ => None,
    }
}

struct FillMember<'a> {
    entity: &'a Entity,
    cell: Option<&'a CellSymbology>,
    boundary: HatchLoop,
}

struct FillPlane<'a> {
    origin: Point3,
    normal: Vec3,
    members: Vec<FillMember<'a>>,
}

impl FillPlane<'_> {
    fn contains(&self, n: Vec3, edge: &HatchEdge, origin: Point3) -> bool {
        if self.normal.cross(n).length() > 1e-12 || !on_plane(self.origin, self.normal, origin) {
            return false;
        }
        match edge {
            HatchEdge::Polyline { vertices, .. } => vertices
                .iter()
                .all(|v| on_plane(self.origin, self.normal, v.position)),
            HatchEdge::Arc { radius, .. } => self.normal.cross(n).length() * radius.abs() <= 1e-9,
            HatchEdge::Ellipse {
                major_axis, ratio, ..
            } => self.normal.cross(n).length() * major_axis.length() * ratio.abs().max(1.0) <= 1e-9,
            _ => false,
        }
    }
}

// Quantized plane coordinates index candidates. Membership is checked again
// against the actual boundary before combining loops into a single DXF HATCH.
fn plane_key(n: Vec3, origin: Point3) -> [u64; 4] {
    let quantize = |v: f64, step: f64| {
        let q = (v / step).round();
        if q == 0.0 { 0 } else { q.to_bits() }
    };
    [
        quantize(n.x, 1e-12),
        quantize(n.y, 1e-12),
        quantize(n.z, 1e-12),
        quantize(Point3::default().vector_to(origin).dot(n), 1e-9),
    ]
}

// All block children are visited. A complex shape may contribute one path per
// child and a circular arc may contribute three vertices.
fn fill_work(list: &[Entity], depth: u32) -> u64 {
    list.iter().fold(1_u64, |sum, e| {
        if depth == 0 && !hole(e) && !solid_fill(e) {
            return sum.saturating_add(1);
        }
        let cost = match &e.kind {
            EntityKind::Polyline { vertices, .. } => vertices.len() as u64 + 1,
            EntityKind::Group { children, .. } if depth < 64 => fill_work(children, depth + 1),
            _ => 4,
        };
        sum.saturating_add(cost)
            .saturating_add(e.layer.as_ref().map_or(0, |name| name.len() as u64))
    })
}

/// Projects only boundary geometry and its display attributes. A placed fill
/// must not duplicate a block's raw DGN records, tags or unrelated metadata.
fn projected_fill(e: &Entity, tf: &Transform) -> Option<Entity> {
    let (edge, normal) = boundary(e)?;
    let (kind, ty) = match edge {
        HatchEdge::Polyline { vertices, closed } => (
            EntityKind::Polyline {
                vertices,
                closed,
                normal,
            },
            6,
        ),
        HatchEdge::Arc { center, radius, .. } => (
            EntityKind::Circle {
                center,
                radius,
                normal,
            },
            15,
        ),
        HatchEdge::Ellipse {
            center,
            major_axis,
            ratio,
            start_param,
            end_param,
            ..
        } => (
            EntityKind::Ellipse {
                center,
                major_axis,
                ratio,
                start_param,
                end_param,
                normal,
            },
            15,
        ),
        _ => return None,
    };
    let mut moved = Entity::new(kind).transformed(tf);
    moved.layer.clone_from(&e.layer);
    moved.lineweight = e.lineweight;
    moved.visible = e.visible;
    moved.props.insert("dgn.type".into(), MValue::Int(ty));
    for key in ["dgn.fill_rgb", "dgn.fill_color"] {
        if let Some(MValue::Int(n)) = e.props.get(key) {
            moved.props.insert(key.into(), MValue::Int(*n));
        }
    }
    if hole(e) {
        moved.props.insert("dgn.hole".into(), MValue::Bool(true));
    }
    Some(moved)
}

impl Writer<'_> {
    fn project_members(&mut self, b: &Block, tf: &Transform) -> Vec<Entity> {
        b.entities
            .iter()
            .filter(|e| hole(e) || solid_fill(e))
            .filter_map(|e| {
                projected_fill(e, tf).or_else(|| {
                    self.fill_skipped();
                    None
                })
            })
            .collect()
    }

    fn fill_skipped(&mut self) {
        self.warn(
            "dxf.write.fill_skipped",
            "filled DGN element without a planar boundary loop (complex shape parts that are \
             splines, non-circular or off one plane, or fewer than 3 points), no HATCH written"
                .into(),
        );
    }

    pub(super) fn element_fill(
        &mut self,
        out: &mut Out,
        e: &Entity,
        a: &Attr,
        group: Option<&str>,
        depth: u32,
    ) {
        if self.r12 {
            return;
        }
        if let EntityKind::Insert { block, .. } = &e.kind {
            if e.visible && self.absorbed_fills.contains(block) {
                self.placed_fills(out, e, a, group, depth);
            }
            return;
        }
        if !fillable(e) {
            return;
        }
        let Some(color) = fill_color(e) else {
            return;
        };
        let Some((edge, normal)) = boundary(e) else {
            self.fill_skipped();
            return;
        };
        let a = self.fill_attr(a, color, None);
        let loops = [HatchLoop {
            edges: vec![edge],
            external: true,
        }];
        self.hatch(
            out, e, &a, &loops, true, None, 1.0, 0.0, normal, group, depth,
        );
    }

    /// A by-cell fill outside its block takes the placing cell's colour (`cell`, else the
    /// placement being filled), and with a by-level colour the cell's level.
    fn fill_attr(&mut self, a: &Attr, color: Color, cell: Option<CellSymbology>) -> Attr {
        let mut a = Attr {
            color,
            linetype: None,
            ..a.clone()
        };
        if color == Color::ByBlock
            && let Some(cell) = cell.or_else(|| self.byblock_fill.clone())
        {
            a.color = cell.color;
            if cell.color == Color::ByLayer {
                a.layer = self.layers.add(cell.layer.as_deref().unwrap_or("0"));
            }
        }
        a
    }

    /// Fills of a shared cell whose fills a placing cell merges, at another placement: the
    /// block itself draws none.
    fn placed_fills(
        &mut self,
        out: &mut Out,
        insert: &Entity,
        a: &Attr,
        group: Option<&str>,
        depth: u32,
    ) {
        let EntityKind::Insert {
            block,
            position,
            scale,
            rotation,
            normal,
            rows,
            columns,
            row_spacing,
            column_spacing,
            ..
        } = &insert.kind
        else {
            return;
        };
        let Some(&source) = self.block_index.get(block.as_str()) else {
            return;
        };
        let outer = self.byblock_fill.replace(CellSymbology {
            color: insert.color,
            layer: insert.layer.clone(),
        });
        for row in 0..(*rows).max(1) {
            for column in 0..(*columns).max(1) {
                let offset = Vec3::new(
                    f64::from(column) * column_spacing,
                    f64::from(row) * row_spacing,
                    0.0,
                );
                let tf = Transform::from_insert_offset(
                    *position,
                    *scale,
                    *rotation,
                    *normal,
                    source.block.base_point,
                    offset,
                );
                let moved = self.project_members(source.block, &tf);
                if self
                    .hole_cell_fill(out, &moved, a.owner, a.paper, group, depth, false)
                    .is_none()
                {
                    for m in &moved {
                        let ma = self.attr(m, a.owner, a.paper);
                        self.element_fill(out, m, &ma, group, depth);
                    }
                }
            }
        }
        self.byblock_fill = outer;
    }

    /// Finds, before any block is written, the shared cells whose fills a placing cell
    /// merges (see [`placed_holes`]). A block whose own fills are merged elsewhere merges
    /// none of the shared cells it places, so theirs stay their own.
    pub(super) fn plan_cell_fills(&mut self) -> cadkit_core::Result<()> {
        if self.r12 {
            return Ok(());
        }
        let doc = self.doc;
        let mut blocks = HashMap::new();
        for b in doc.blocks.iter().filter(|b| !b.is_xref) {
            blocks.entry(b.name.as_str()).or_insert_with(|| FillBlock {
                block: b,
                has_hole: b.entities.iter().any(hole),
                has_solid: b.entities.iter().any(solid_fill),
            });
        }
        if !blocks.values().any(|b| b.has_hole) {
            return Ok(());
        }
        let merge = |list: &[Entity]| {
            let placed = placed_holes(&blocks, list);
            (!placed.is_empty() && grouped(list, &placed)).then(|| {
                placed
                    .iter()
                    .map(|p| p.source.block.name.clone())
                    .collect::<Vec<_>>()
            })
        };
        let mut absorbed = HashSet::new();
        let lists = doc
            .models
            .iter()
            .map(|m| m.entities.as_slice())
            .chain(doc.blocks.iter().map(|b| b.entities.as_slice()));
        for list in lists {
            walk(
                list,
                &mut |e| {
                    if let EntityKind::Group { children, .. } = &e.kind
                        && let Some(names) = merge(children)
                    {
                        absorbed.extend(names);
                    }
                },
                0,
            );
        }
        let block_merges: Vec<(String, Vec<String>)> = doc
            .blocks
            .iter()
            .filter(|b| !b.is_xref)
            .filter_map(|b| merge(&b.entities).map(|names| (b.name.clone(), names)))
            .collect();
        let candidates: HashSet<String> = absorbed
            .iter()
            .chain(block_merges.iter().flat_map(|(_, names)| names))
            .cloned()
            .collect();
        let mut merging = HashSet::new();
        for (owner, names) in block_merges {
            if !candidates.contains(&owner) {
                merging.insert(owner);
                absorbed.extend(names);
            }
        }
        // Charge every placement of an absorbed block before any expanded geometry
        // is cloned or emitted, including each member of an INSERT array.
        let costs: HashMap<_, _> = blocks
            .iter()
            .filter(|(name, _)| absorbed.contains(**name))
            .map(|(&name, source)| {
                let entities = &source.block.entities;
                let members = entities.iter().filter(|e| hole(e) || solid_fill(e)).count() as u64;
                (name, (fill_work(entities, 0), members))
            })
            .collect();
        let mut work = 0u64;
        for list in doc
            .models
            .iter()
            .map(|m| &m.entities)
            .chain(doc.blocks.iter().map(|b| &b.entities))
        {
            walk(
                list,
                &mut |e| {
                    if let EntityKind::Insert {
                        block,
                        rows,
                        columns,
                        ..
                    } = &e.kind
                        && e.visible
                        && let Some((cost, members)) = costs.get(block.as_str())
                    {
                        let copies = u64::from((*rows).max(1)) * u64::from((*columns).max(1));
                        // By-cell colours can put every fill on this placement's layer.
                        let layer_cost = e.layer.as_ref().map_or(0, |name| name.len() as u64);
                        let per_copy = cost.saturating_add(layer_cost.saturating_mul(*members));
                        work = work.saturating_add(per_copy.saturating_mul(copies));
                    }
                },
                0,
            );
        }
        if work > MAX_SHARED_FILL_WORK {
            return Err(cadkit_core::Error::limit(
                cadkit_core::LimitKind::Work,
                "DGN shared-cell fill expansion".into(),
            ));
        }
        self.block_index = blocks;
        self.absorbed_fills = absorbed;
        self.merging_blocks = merging;
        Ok(())
    }

    /// Whether a cell child writes no fill of its own: its fills went into the cell's HATCH
    /// (`merged`: `Some(true)` with the placed shared cells), or into a placing cell's
    /// (`absorbed`, for the top level of a shared cell).
    pub(super) fn merged_child(&self, merged: Option<bool>, absorbed: bool, c: &Entity) -> bool {
        if matches!(c.kind, EntityKind::Insert { .. }) {
            merged == Some(true) && placement(&self.block_index, c).is_some()
        } else {
            merged.is_some() || absorbed
        }
    }

    /// Entities of a block definition (a DGN shared cell): its top level is a cell's
    /// children, so hole shapes there cut the filled solids too.
    pub(super) fn write_block_entities(&mut self, out: &mut Out, block: &Block, owner: u64) {
        let absorbed = self.absorbed_fills.contains(&block.name);
        let merged = if absorbed {
            None
        } else {
            let with_placed = self.merging_blocks.contains(&block.name);
            self.hole_cell_fill(out, &block.entities, owner, false, None, 0, with_placed)
        };
        for e in &block.entities {
            self.no_fill = self.merged_child(merged, absorbed, e);
            self.write_entity(out, e, owner, false, None, 0);
        }
        out.buf.push_str(&std::mem::take(&mut self.late_fills));
    }

    /// One HATCH for a cell with holes and filled solids, `Some(true)` when it took the
    /// fills of the shared cells the cell places (`with_placed`, see [`placed_holes`]);
    /// `None` when the children fill one by one.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn hole_cell_fill(
        &mut self,
        out: &mut Out,
        children: &[Entity],
        owner: u64,
        paper: bool,
        group: Option<&str>,
        depth: u32,
        with_placed: bool,
    ) -> Option<bool> {
        let placed = if with_placed {
            placed_holes(&self.block_index, children)
        } else {
            Vec::new()
        };
        // MicroStation draws a cell of filled holes without a filled solid as filled: the
        // holes are then filled like any element.
        if !grouped(children, &placed) {
            return None;
        }
        let took_placed = !placed.is_empty();
        if self.r12 {
            return Some(took_placed);
        }
        let mut moved = Vec::new();
        for p in &placed {
            moved.extend(
                self.project_members(p.source.block, &p.tf)
                    .into_iter()
                    .map(|e| (e, &p.cell)),
            );
        }
        let mut planes: Vec<FillPlane<'_>> = Vec::new();
        let mut indices: HashMap<[u64; 4], usize> = HashMap::new();
        let members = children
            .iter()
            .map(|c| (c, None))
            .chain(moved.iter().map(|(c, cell)| (c, Some(*cell))));
        for (c, cell) in members.filter(|(e, _)| hole(e) || solid_fill(e)) {
            let Some((edge, n)) = boundary(c) else {
                self.fill_skipped();
                continue;
            };
            let Some(origin) = boundary_origin(&edge) else {
                continue;
            };
            let key = plane_key(n, origin);
            let existing = indices
                .get(&key)
                .copied()
                .filter(|&i| planes.get(i).is_some_and(|p| p.contains(n, &edge, origin)));
            let index = existing.unwrap_or_else(|| {
                let i = planes.len();
                indices.insert(key, i);
                planes.push(FillPlane {
                    origin,
                    normal: n,
                    members: Vec::new(),
                });
                i
            });
            if let Some(plane) = planes.get_mut(index) {
                plane.members.push(FillMember {
                    entity: c,
                    cell,
                    boundary: HatchLoop {
                        edges: vec![edge],
                        external: !hole(c),
                    },
                });
            }
        }
        let mut late = self.out();
        let target = if moved.is_empty() { out } else { &mut late };
        for plane in planes {
            let solid = plane
                .members
                .iter()
                .find(|m| m.boundary.external)
                .map(|m| (m.entity, m.cell));
            let has_hole = plane.members.iter().any(|m| !m.boundary.external);
            if let Some((e, cell)) = solid.filter(|_| has_hole) {
                let loops: Vec<_> = plane.members.into_iter().map(|m| m.boundary).collect();
                let base = self.attr(e, owner, paper);
                let a = self.fill_attr(&base, fill_color(e)?, cell.cloned());
                self.hatch(
                    target,
                    e,
                    &a,
                    &loops,
                    true,
                    None,
                    1.0,
                    0.0,
                    plane.normal,
                    group,
                    depth,
                );
            } else {
                for member in plane.members {
                    let Some(color) = fill_color(member.entity) else {
                        continue;
                    };
                    let base = self.attr(member.entity, owner, paper);
                    let a = self.fill_attr(&base, color, member.cell.cloned());
                    let mut boundary = member.boundary;
                    boundary.external = true;
                    self.hatch(
                        target,
                        member.entity,
                        &a,
                        &[boundary],
                        true,
                        None,
                        1.0,
                        0.0,
                        plane.normal,
                        group,
                        depth,
                    );
                }
            }
        }
        self.late_fills.push_str(&late.buf);
        Some(took_placed)
    }
}
