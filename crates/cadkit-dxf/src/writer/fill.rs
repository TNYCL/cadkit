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
    Block, Color, Entity, EntityKind, GroupKind, HatchEdge, HatchLoop, Transform, Value as MValue,
    Vec3, Vertex,
};

use super::Writer;
use super::complex::fill_loop;
use super::entities::Attr;
use super::out::Out;
use super::walk;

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

struct Placement<'d> {
    block: &'d Block,
    tf: Transform,
    cell: CellSymbology,
    uniform: bool,
}

fn placement<'d>(blocks: &HashMap<&str, &'d Block>, c: &Entity) -> Option<Placement<'d>> {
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
    let (sx, sy) = (scale.x.abs(), scale.y.abs());
    Some(Placement {
        block: b,
        tf: Transform::from_insert(*position, *scale, *rotation, *normal, b.base_point),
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
fn placed_holes<'d>(blocks: &HashMap<&str, &'d Block>, children: &[Entity]) -> Vec<Placement<'d>> {
    let placed: Vec<_> = children
        .iter()
        .filter_map(|c| placement(blocks, c))
        .collect();
    if placed.iter().all(|p| p.uniform) && placed.iter().any(|p| p.block.entities.iter().any(hole))
    {
        placed
    } else {
        Vec::new()
    }
}

fn grouped(children: &[Entity], placed: &[Placement<'_>]) -> bool {
    let all = || {
        children
            .iter()
            .chain(placed.iter().flat_map(|p| &p.block.entities))
    };
    all().any(hole) && all().any(solid_fill)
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
    let up = |n: Vec3| if n.z < 0.0 { n.scaled(-1.0) } else { n };
    boundary_raw(e).map(|(edge, n)| (edge, up(n)))
}

fn boundary_raw(e: &Entity) -> Option<(HatchEdge, Vec3)> {
    match &e.kind {
        EntityKind::Polyline {
            vertices, normal, ..
        } => {
            let vertices = without_repeats(vertices);
            let points: Vec<_> = vertices.iter().map(|v| v.position).collect();
            // Shapes come with a +Z normal; a 3D shape's own plane keeps its elevation.
            let n = cadkit_core::polygon::normal(&points).unwrap_or(*normal);
            let edge = HatchEdge::Polyline {
                vertices,
                closed: true,
            };
            (points.len() >= 3).then_some((edge, n))
        }
        EntityKind::Group { children, .. } => {
            // `dgn.stored_components`: the DGN reader's count of the components MicroStation fills.
            let stored = match e.props.get("dgn.stored_components") {
                Some(MValue::Int(n)) => usize::try_from(*n).ok().and_then(|n| children.get(..n)),
                _ => None,
            }
            .map(|kept| {
                Entity::new(EntityKind::Group {
                    group_kind: GroupKind::ComplexShape,
                    name: None,
                    origin: None,
                    children: kept.to_vec(),
                })
            });
            fill_loop(stored.as_ref().unwrap_or(e)).map(|c| {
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

impl Writer<'_> {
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
        let Some(p) = placement(&self.block_index, insert) else {
            self.warn(
                "dxf.write.fill_skipped",
                "fills of a DGN shared cell placed as an insert array, no HATCH written".into(),
            );
            return;
        };
        let moved: Vec<Entity> = p
            .block
            .entities
            .iter()
            .filter(|c| hole(c) || solid_fill(c))
            .map(|c| c.transformed(&p.tf))
            .collect();
        let outer = self.byblock_fill.replace(p.cell);
        if self
            .hole_cell_fill(out, &moved, a.owner, a.paper, group, depth, false)
            .is_none()
        {
            for m in &moved {
                let ma = self.attr(m, a.owner, a.paper);
                self.element_fill(out, m, &ma, group, depth);
            }
        }
        self.byblock_fill = outer;
    }

    /// Finds, before any block is written, the shared cells whose fills a placing cell
    /// merges (see [`placed_holes`]). A block whose own fills are merged elsewhere merges
    /// none of the shared cells it places, so theirs stay their own.
    pub(super) fn plan_cell_fills(&mut self) {
        let doc = self.doc;
        let mut blocks = HashMap::new();
        for b in doc.blocks.iter().filter(|b| !b.is_xref) {
            blocks.entry(b.name.as_str()).or_insert(b);
        }
        let merge = |list: &[Entity]| {
            let placed = placed_holes(&blocks, list);
            (!placed.is_empty() && grouped(list, &placed)).then(|| {
                placed
                    .iter()
                    .map(|p| p.block.name.clone())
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
        self.block_index = blocks;
        self.absorbed_fills = absorbed;
        self.merging_blocks = merging;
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
        let moved: Vec<(Entity, &CellSymbology)> = placed
            .iter()
            .flat_map(|p| {
                p.block
                    .entities
                    .iter()
                    .filter(|c| hole(c) || solid_fill(c))
                    .map(|c| (c.transformed(&p.tf), &p.cell))
            })
            .collect();
        let mut solid: Option<(&Entity, Option<&CellSymbology>)> = None;
        let mut normal = None;
        let mut loops = Vec::new();
        let members = children
            .iter()
            .map(|c| (c, None))
            .chain(moved.iter().map(|(c, cell)| (c, Some(*cell))));
        for (c, cell) in members {
            let is_hole = hole(c);
            if !is_hole && !solid_fill(c) {
                continue;
            }
            let Some((edge, n)) = boundary(c) else {
                self.fill_skipped();
                continue;
            };
            if !is_hole {
                solid.get_or_insert((c, cell));
            }
            normal.get_or_insert(n);
            loops.push(HatchLoop {
                edges: vec![edge],
                external: !is_hole,
            });
        }
        let (Some((solid, cell)), Some(normal)) = (solid, normal) else {
            return Some(took_placed);
        };
        let Some(color) = fill_color(solid) else {
            return Some(took_placed);
        };
        let base = self.attr(solid, owner, paper);
        let sa = self.fill_attr(&base, color, cell.cloned());
        if moved.is_empty() {
            self.hatch(
                out, solid, &sa, &loops, true, None, 1.0, 0.0, normal, group, depth,
            );
        } else {
            let mut late = self.out();
            self.hatch(
                &mut late, solid, &sa, &loops, true, None, 1.0, 0.0, normal, group, depth,
            );
            self.late_fills.push_str(&late.buf);
        }
        Some(took_placed)
    }
}
