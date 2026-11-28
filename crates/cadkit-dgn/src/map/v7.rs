//! V7 file -> `Document`.

use std::collections::{BTreeSet, HashMap};

use cadkit_core::{
    Block, Document, Format, Layer, LengthUnit, Model, ModelKind, Props, ReadOptions, Result,
    SourceInfo, Units, Value, Warning,
};

use crate::budget::Budget;
use crate::le;
use crate::map::{Item, Mapper, Node, Xf, tree_v7, unit_from_label};
use crate::native::element::ElementData;
use crate::native::v7::{self, V7Slice, V7View, description_end_bytes};
use crate::text::{self, TextDecoder};

pub(crate) fn read(bytes: &[u8], options: &ReadOptions) -> Result<Document> {
    let mut budget = Budget::new(options.limits);
    let enc = text::encoding_for(options.fallback_codepage.as_deref());
    let file = v7::scan(bytes, &mut budget, enc)?;
    Ok(map_file(&file, options, enc))
}

/// Records that are design data rather than drawn elements.
fn is_control(item: &Item<'_>) -> bool {
    let h = &item.el.header;
    !h.has_display_header
        || matches!(h.type_code, 5 | 8 | 66)
        || matches!(
            item.el.data,
            ElementData::Tcb(_) | ElementData::ColorTable { .. } | ElementData::TagSet(_)
        )
}

/// Description words (u16 at 36) and the element count (u16 at 38) wrap past 128 KiB.
const WRAP_BYTES: usize = 1 << 17;

struct Open {
    idx: usize,
    end: usize,
    count: Option<u16>,
}

/// `end` is a record boundary and the records in `(idx, end)` match `count` mod 65536.
fn fits(offsets: &[usize], idx: usize, count: Option<u16>, end: usize) -> bool {
    offsets
        .binary_search(&end)
        .is_ok_and(|j| count.is_none_or(|c| j.saturating_sub(idx + 1) % 65536 == usize::from(c)))
}

/// `end + k * 128 KiB` for k >= 1 up to `limit`, empty once `steps` is spent.
fn wraps(
    end: usize,
    limit: usize,
    steps: &mut usize,
) -> impl DoubleEndedIterator<Item = usize> + use<> {
    let mut max_k = limit.saturating_sub(end) / WRAP_BYTES;
    if max_k > *steps {
        max_k = 0;
    }
    *steps -= max_k;
    (1..=max_k).map(move |k| end + k * WRAP_BYTES)
}

/// Moves the open headers ending before `target` by multiples of 128 KiB so that they
/// contain it, or changes nothing when one of them cannot.
fn extend_open(
    open: &mut [Open],
    target: usize,
    limit: usize,
    offsets: &[usize],
    steps: &mut usize,
    ends: &mut [Option<usize>],
) -> bool {
    let mut moved = Vec::new();
    let mut need = target;
    for o in open.iter().rev() {
        if o.end >= need {
            break;
        }
        let Some(e) =
            wraps(o.end, limit, steps).find(|&e| e >= need && fits(offsets, o.idx, o.count, e))
        else {
            return false;
        };
        moved.push(e);
        need = e;
    }
    for (o, e) in open.iter_mut().rev().zip(moved) {
        o.end = e;
        if let Some(slot) = ends.get_mut(o.idx) {
            *slot = Some(e);
        }
    }
    true
}

/// Repairs description ends that a wrapped u16 word count put in the wrong place.
///
/// An end is accepted when it falls on a record boundary and, for headers with a count
/// (7, 12, 14, 18, 19), the number of records inside the description (nested headers and
/// their components included) equals the stored count mod 65536. A header that is not a
/// component takes the end of the following component run instead when it lies a multiple
/// of 128 KiB further and passes. Otherwise the largest passing `end + k * 128 KiB` inside
/// the enclosing header wins (counts repeat every 65536 records); next, one beyond it that
/// the enclosing headers can be moved to contain; then an end on a record boundary is
/// kept, and an end off the grid becomes the end of the component run. Deleted headers are
/// left alone.
fn repair_wrapped_ends(
    records: &[V7Slice<'_>],
    stream_end: usize,
    ends: &mut [Option<usize>],
) -> Option<Warning> {
    let stored = ends.to_vec();
    let offsets: Vec<usize> = records
        .iter()
        .map(|r| r.offset)
        .chain([stream_end])
        .collect();
    let mut next = stream_end;
    let mut run_end: Vec<usize> = records
        .iter()
        .rev()
        .map(|r| {
            if r.bytes.first().is_none_or(|b| b & 0x80 == 0) {
                next = r.offset;
            }
            next
        })
        .collect();
    run_end.reverse();
    let mut steps = records.len().saturating_mul(4).saturating_add(1 << 16);
    let mut open: Vec<Open> = Vec::new();
    for (i, r) in records.iter().enumerate() {
        while open.last().is_some_and(|o| o.end <= r.offset) {
            open.pop();
        }
        let Some(end) = ends.get(i).copied().flatten() else {
            continue;
        };
        let b1 = le::u8_at(r.bytes, 1).unwrap_or(0);
        if b1 & 0x80 != 0 {
            continue;
        }
        let t = b1 & 0x7f;
        let count = matches!(t, 7 | 12 | 14 | 18 | 19)
            .then(|| le::u16_at(r.bytes, 38))
            .flatten();
        let parent = open.last().map_or(stream_end, |o| o.end);
        let end = if matches!(t, 2 | 7 | 12 | 14 | 18 | 19 | 34) {
            let ok = |e: usize| fits(&offsets, i, count, e);
            let run = run_end.get(i + 1).copied().unwrap_or(stream_end);
            let component = r.bytes.first().is_some_and(|b| b & 0x80 != 0);
            let fixed = if !component && run > end && (run - end) % WRAP_BYTES == 0 && ok(run) {
                run
            } else if ok(end) {
                end
            } else if let Some(e) = wraps(end, parent.min(run), &mut steps)
                .rev()
                .find(|&e| ok(e))
            {
                e
            } else if let Some(e) = (parent < run)
                .then(|| {
                    wraps(end, run, &mut steps)
                        .rev()
                        .find(|&e| e > parent && ok(e))
                })
                .flatten()
                .filter(|&e| extend_open(&mut open, e, run, &offsets, &mut steps, ends))
            {
                e
            } else if offsets.binary_search(&end).is_ok() {
                end
            } else {
                parent.min(run)
            };
            if let Some(slot) = ends.get_mut(i) {
                *slot = Some(fixed);
            }
            fixed
        } else {
            end
        };
        if end > r.offset {
            let parent = open.last().map_or(usize::MAX, |o| o.end);
            open.push(Open {
                idx: i,
                end: end.min(parent),
                count,
            });
        }
    }
    let mut repaired = records
        .iter()
        .zip(ends.iter().zip(stored))
        .filter(|(_, (now, before))| now.is_some() && *now != before);
    let (r, (now, _)) = repaired.next()?;
    let n = 1 + repaired.count();
    let t = le::u8_at(r.bytes, 1).unwrap_or(0) & 0x7f;
    let words = le::u16_at(r.bytes, 36).unwrap_or(0);
    let count = matches!(t, 7 | 12 | 14 | 18 | 19)
        .then(|| le::u16_at(r.bytes, 38))
        .flatten()
        .map_or_else(|| "-".to_owned(), |c| c.to_string());
    let fixed = now.unwrap_or_default();
    let mut message = format!(
        "complex header description length repaired: type {t} header at {} stores {words} \
         description words (count {count}); its description ends at {fixed}",
        r.offset
    );
    if n > 1 {
        message.push_str(&format!(" ({n} occurrences)"));
    }
    Some(Warning::new("dgn.v7_complex_length_wrapped", message).with_offset(r.offset as u64))
}

/// MicroStation reads a complex shape whose description length wrapped only up to the
/// stored length and fills the components that start within it; records those counts for
/// the DXF fill.
fn stored_components(
    nodes: &[Node],
    items: &[Item<'_>],
    wrapped: &HashMap<u64, u64>,
    out: &mut HashMap<u64, usize>,
) {
    for node in nodes {
        if let Some(it) = items.get(node.idx)
            && it.el.header.type_code == 14
            && let Some(&end) = wrapped.get(&it.offset)
        {
            let n = node
                .children
                .iter()
                .filter(|c| items.get(c.idx).is_some_and(|c| c.offset < end))
                .count();
            if n < node.children.len() {
                out.insert(it.offset, n);
            }
        }
        stored_components(&node.children, items, wrapped, out);
    }
}

fn map_file(file: &V7View<'_>, options: &ReadOptions, enc: TextDecoder) -> Document {
    let mut m = Mapper::new(options.keep_raw, options.limits.max_depth);
    m.apply_options(options);
    let mut warnings = file.warnings.clone();

    let mut ends: Vec<Option<usize>> = file
        .records
        .iter()
        .map(|r| description_end_bytes(r.offset, r.bytes))
        .collect();
    let stored = ends.clone();
    warnings.extend(repair_wrapped_ends(
        &file.records,
        file.end_offset,
        &mut ends,
    ));
    let wrapped: HashMap<u64, u64> = file
        .records
        .iter()
        .zip(ends.iter().zip(stored))
        .filter(|(_, (now, before))| **now != *before)
        .filter_map(|(r, (_, before))| Some((r.offset as u64, before? as u64)))
        .collect();
    let all: Vec<(Item<'_>, Option<u64>)> = file
        .records
        .iter()
        .zip(ends)
        .map(|(r, end)| {
            let item = Item {
                el: v7::decode_bytes(r.bytes, file.is_3d, enc, &options.limits),
                raw: r.bytes,
                offset: r.offset as u64,
            };
            (item, end.map(|e| e as u64))
        })
        .collect();
    let deleted = all.iter().filter(|(i, _)| i.el.header.deleted).count();

    // Tables: the last color table wins (GDAL dgnlib), tag sets by set number.
    for (it, _) in &all {
        match &it.el.data {
            ElementData::ColorTable { colors } if !it.el.header.deleted => {
                for (dst, src) in m.palette.iter_mut().zip(colors.iter()) {
                    *dst = *src;
                }
            }
            ElementData::TagSet(ts) => {
                if let Some(n) = ts.number {
                    m.tag_sets.insert(u64::from(n), ts.clone());
                }
            }
            _ => {}
        }
    }

    // Units: UOR per master = sub-units per master * UOR per sub-unit.
    let tcb = file.tcb.as_ref();
    let upm = tcb
        .map(|t| f64::from(t.subunits_per_master) * f64::from(t.uor_per_subunit))
        .filter(|v| v.is_finite() && *v > 0.0);
    if upm.is_none() {
        warnings.push(cadkit_core::Warning::new(
            "dgn.v7_units",
            "design header has no usable units; coordinates are in UOR",
        ));
    }
    let xf = Xf {
        origin: tcb.map_or([0.0; 3], |t| t.origin),
        scale: upm.map_or(1.0, |u| 1.0 / u),
    };
    let units = match tcb.and_then(|t| unit_from_label(&t.master_label)) {
        Some((unit, meters)) => Units::new(unit).with_meters_per_unit(meters),
        None => Units::new(LengthUnit::Unitless),
    };

    // Drawn records only: deleted and control records do not take part in the hierarchy.
    let (items, ends): (Vec<Item<'_>>, Vec<Option<u64>>) = all
        .into_iter()
        .filter(|(i, _)| !i.el.header.deleted && !is_control(i))
        .unzip();
    let tree = tree_v7(&items, &ends, options.limits.max_depth);
    if !wrapped.is_empty() {
        stored_components(&tree, &items, &wrapped, &mut m.stored_components);
    }

    let mut blocks = Vec::new();
    let mut entities = Vec::new();
    for node in &tree {
        let Some(it) = items.get(node.idx) else {
            continue;
        };
        if let ElementData::SharedCellDefinition(c) = &it.el.data {
            let rel = xf.relative();
            let name = c
                .name
                .clone()
                .unwrap_or_else(|| format!("DGN_SHARED_CELL_{}", it.offset));
            let entities = node
                .children
                .iter()
                .filter_map(|ch| m.entity(&items, ch, &rel, 1))
                .collect();
            let mut props = Props::new();
            props.insert("dgn.type".into(), Value::Int(34));
            blocks.push(
                Block::new(name)
                    .with_base_point(rel.pt(c.origin))
                    .with_entities(entities)
                    .with_props(props),
            );
            continue;
        }
        if let Some(e) = m.entity(&items, node, &xf, 0) {
            entities.push(e);
        }
    }

    let levels: BTreeSet<u32> = m.used_levels.clone();
    let layers = levels
        .into_iter()
        .map(|l| Layer::new(m.level_name(l)).with_id(u64::from(l)))
        .collect();

    let mut model_props = Props::new();
    if let Some(u) = upm {
        model_props.insert("dgn.uor_per_master".into(), Value::Float(u));
    }
    if let Some(t) = tcb {
        model_props.insert(
            "dgn.master_unit".into(),
            Value::Text(t.master_label.clone()),
        );
        model_props.insert("dgn.sub_unit".into(), Value::Text(t.sub_label.clone()));
        model_props.insert(
            "dgn.sub_units_per_master".into(),
            Value::Int(i64::from(t.subunits_per_master)),
        );
        model_props.insert(
            "dgn.global_origin".into(),
            Value::List(t.origin.iter().map(|v| Value::Float(*v)).collect()),
        );
    }
    model_props.insert("dgn.element_count".into(), Value::Int(items.len() as i64));
    let mut props = Props::new();
    props.insert(
        "dgn.record_count".into(),
        Value::Int(file.records.len() as i64),
    );
    props.insert("dgn.deleted_count".into(), Value::Int(deleted as i64));
    props.insert("dgn.end_offset".into(), Value::Int(file.end_offset as i64));
    if let Some(sets) = m.tag_sets_value() {
        props.insert("dgn.tag_sets".into(), sets);
    }
    let text_styles = m.text_styles();
    let linetypes = m.linetypes(units.meters_per_unit);
    warnings.extend(m.finish_warnings());
    {
        let mut doc = Document::default();
        doc.source =
            SourceInfo::new(Format::DgnV7, "V7").with_codepage(enc.name().to_ascii_lowercase());
        doc.units = units;
        doc.layers = layers;
        doc.linetypes = linetypes;
        doc.text_styles = text_styles;
        doc.blocks = blocks;
        doc.models = vec![
            Model::new("Default", ModelKind::Model)
                .with_id(0)
                .with_is_3d(file.is_3d)
                .with_entities(entities)
                .with_props(model_props),
        ];
        doc.props = props;
        doc.warnings = warnings;
        doc
    }
}

#[cfg(test)]
mod tests {
    use cadkit_core::{Document, Entity, EntityKind, GroupKind, ReadOptions, Value};

    use crate::native::v7::tests::{disp, mid, record};

    fn tcb() -> Vec<u8> {
        let mut t = record(9, 8, &[0u8; 1532]);
        t[1112..1116].copy_from_slice(&mid(10));
        t[1116..1120].copy_from_slice(&mid(100));
        t[1120..1124].copy_from_slice(b"m mm");
        t
    }

    fn line(x0: i32, y0: i32, x1: i32, y1: i32, complex: bool) -> Vec<u8> {
        let mut body = disp(2, 1, 0);
        for v in [x0, y0, x1, y1] {
            body.extend(mid(v));
        }
        let mut r = record(3, 7, &body);
        if complex {
            r[0] |= 0x80;
        }
        r
    }

    #[test]
    fn complex_chain_groups_its_components() {
        let a = line(0, 0, 1000, 0, true);
        let b = line(1000, 0, 1000, 1000, true);
        let mut head = disp(0, 0, 0);
        head.extend(&0u16.to_le_bytes());
        head.extend(&2u16.to_le_bytes());
        head.extend([0u8; 8]);
        let mut chain = record(12, 7, &head);
        // The description length counts words after byte 38 of the header.
        let words = ((chain.len() - 38 + a.len() + b.len()) / 2) as u16;
        chain[36..38].copy_from_slice(&words.to_le_bytes());
        let mut file = tcb();
        file.extend(chain);
        file.extend(a);
        file.extend(b);
        file.extend(line(0, 0, 0, 500, false));
        file.extend([0xff, 0xff]);

        let doc = crate::read(&file, &ReadOptions::default()).unwrap();
        assert_eq!(doc.units.unit, cadkit_core::LengthUnit::Meter);
        let m = &doc.models[0];
        assert_eq!(m.entities.len(), 2, "{:?}", m.entities);
        let EntityKind::Group {
            group_kind,
            children,
            ..
        } = &m.entities[0].kind
        else {
            panic!()
        };
        assert_eq!(*group_kind, GroupKind::ComplexChain);
        assert_eq!(children.len(), 2);
        let EntityKind::Line { end, .. } = children[1].kind else {
            panic!()
        };
        assert_eq!((end.x, end.y), (1.0, 1.0));
        assert_eq!(m.entities[0].layer.as_deref(), Some("Level 7"));
        assert!(
            doc.warnings.iter().all(|w| w.code != WRAPPED),
            "{:?}",
            doc.warnings
        );
    }

    const WRAPPED: &str = "dgn.v7_complex_length_wrapped";

    /// Header record `t` over `children` bytes; words and `count` stored as u16 truncations.
    fn wrapped_header(t: u8, mut body: Vec<u8>, count: Option<usize>, children: usize) -> Vec<u8> {
        if let Some(n) = count {
            body[34..36].copy_from_slice(&(n as u16).to_le_bytes());
        }
        let mut r = record(t, 7, &body);
        let words = (r.len() - 38 + children) / 2;
        r[36..38].copy_from_slice(&(words as u16).to_le_bytes());
        r
    }

    fn shape_body() -> Vec<u8> {
        let mut b = disp(0, 0, 0);
        b.extend([0u8; 12]);
        b
    }

    /// 64-byte component lines: a wrapped end (true end - 128 KiB) lands on one of them.
    fn long_lines(n: i32) -> Vec<u8> {
        (0..n)
            .flat_map(|i| {
                let mut r = line(i, 0, i + 1, 0, true);
                r.extend([0u8; 12]);
                r[2..4].copy_from_slice(&30u16.to_le_bytes());
                r
            })
            .collect()
    }

    fn read_parts(parts: &[&[u8]]) -> Document {
        let mut file = tcb();
        for p in parts {
            file.extend_from_slice(p);
        }
        file.extend(line(0, 0, 0, 500, false));
        file.extend([0xff, 0xff]);
        crate::read(&file, &ReadOptions::default()).unwrap()
    }

    fn wrapped(doc: &Document) -> usize {
        let w: Vec<_> = doc.warnings.iter().filter(|w| w.code == WRAPPED).collect();
        assert!(w.len() <= 1, "{w:?}");
        w.first().map_or(0, |w| {
            w.message
                .rsplit_once(" (")
                .and_then(|(_, s)| s.strip_suffix(" occurrences)"))
                .map_or(1, |n| n.parse().unwrap_or(0))
        })
    }

    fn children(e: &Entity) -> &[Entity] {
        let EntityKind::Group { children, .. } = &e.kind else {
            panic!("{:?}", e.kind)
        };
        children
    }

    fn group_children(e: &Entity) -> usize {
        let EntityKind::Group {
            group_kind: GroupKind::ComplexShape,
            children,
            ..
        } = &e.kind
        else {
            panic!("{:?}", e.kind)
        };
        children.len()
    }

    fn shared_cell_shape(lines: &[u8], count: usize) -> (Vec<u8>, Vec<u8>) {
        let mut shape = wrapped_header(14, shape_body(), Some(count), lines.len());
        shape[0] |= 0x80;
        let mut cell = wrapped_header(34, vec![0; 176], None, shape.len() + lines.len());
        cell[164..166].copy_from_slice(b"SC");
        (cell, shape)
    }

    #[test]
    fn wrapped_shape_in_a_shared_cell_keeps_its_components() {
        let lines: Vec<u8> = (0..2600).flat_map(|i| line(i, 0, i + 1, 0, true)).collect();
        let (cell, shape) = shared_cell_shape(&lines, 2600);
        let doc = read_parts(&[&cell, &shape, &lines]);
        assert_eq!(doc.models[0].entities.len(), 1, "loose components");
        assert_eq!(doc.blocks.len(), 1);
        assert_eq!(doc.blocks[0].entities.len(), 1);
        assert_eq!(group_children(&doc.blocks[0].entities[0]), 2600);
        assert_eq!(wrapped(&doc), 2, "{:?}", doc.warnings);
    }

    #[test]
    fn shared_cell_end_on_a_component_takes_the_component_run() {
        let lines = long_lines(2100);
        let (cell, shape) = shared_cell_shape(&lines, 2100);
        let doc = read_parts(&[&cell, &shape, &lines]);
        assert_eq!(doc.models[0].entities.len(), 1, "loose components");
        assert_eq!(doc.blocks[0].entities.len(), 1);
        assert_eq!(group_children(&doc.blocks[0].entities[0]), 2100);
        assert_eq!(wrapped(&doc), 2, "{:?}", doc.warnings);
    }

    #[test]
    fn nested_cell_grows_to_hold_the_shape_its_count_repairs() {
        let lines = long_lines(2100);
        let (mut outer, shape) = shared_cell_shape(&lines, 2100);
        let mut cell = wrapped_header(2, vec![0; 96], None, shape.len() + lines.len());
        cell[0] |= 0x80;
        let words = (outer.len() - 38 + cell.len() + shape.len() + lines.len()) / 2;
        outer[36..38].copy_from_slice(&(words as u16).to_le_bytes());
        let doc = read_parts(&[&outer, &cell, &shape, &lines]);
        assert_eq!(doc.models[0].entities.len(), 1, "loose components");
        let block = &doc.blocks[0].entities;
        assert_eq!(block.len(), 1);
        assert_eq!(children(&block[0]).len(), 1);
        assert_eq!(group_children(&children(&block[0])[0]), 2100);
        assert_eq!(wrapped(&doc), 3, "{:?}", doc.warnings);
    }

    #[test]
    fn wrapped_end_on_a_boundary_is_repaired_by_its_count() {
        let lines = long_lines(2100);
        let shape = wrapped_header(14, shape_body(), Some(2100), lines.len());
        let doc = read_parts(&[&shape, &lines]);
        let m = &doc.models[0];
        assert_eq!(m.entities.len(), 2, "loose components");
        assert_eq!(group_children(&m.entities[0]), 2100);
        // The stored end lies 128 KiB (2048 lines of 64 bytes) before the true one.
        assert_eq!(
            m.entities[0].props.get("dgn.stored_components"),
            Some(&Value::Int(52))
        );
        assert_eq!(wrapped(&doc), 1, "{:?}", doc.warnings);
    }

    #[test]
    fn wrong_count_without_a_wrap_keeps_the_stored_end() {
        let a: Vec<u8> = (0..3).flat_map(|i| line(i, 0, i + 1, 0, true)).collect();
        let b: Vec<u8> = (0..5).flat_map(|i| line(i, 9, i + 1, 9, true)).collect();
        let mut chain = wrapped_header(12, shape_body(), Some(2), a.len());
        chain[0] |= 0x80;
        let cell = wrapped_header(2, vec![0; 96], None, chain.len() + a.len() + b.len());
        let doc = read_parts(&[&cell, &chain, &a, &b]);
        let m = &doc.models[0];
        assert_eq!(m.entities.len(), 2);
        assert_eq!(children(&m.entities[0]).len(), 6);
        assert_eq!(children(&children(&m.entities[0])[0]).len(), 3);
        assert_eq!(wrapped(&doc), 0, "{:?}", doc.warnings);
    }

    #[test]
    fn deleted_header_is_not_repaired() {
        let lines: Vec<u8> = (0..2)
            .flat_map(|i| {
                let mut r = line(i, 0, i + 1, 0, true);
                r[1] |= 0x80;
                r
            })
            .collect();
        let mut chain = wrapped_header(12, shape_body(), Some(0), lines.len() - 2);
        chain[1] |= 0x80;
        let doc = read_parts(&[&chain, &lines]);
        assert_eq!(doc.models[0].entities.len(), 1);
        assert_eq!(wrapped(&doc), 0, "{:?}", doc.warnings);
    }

    #[test]
    fn off_grid_end_falls_back_to_the_component_run() {
        let a = line(0, 0, 1000, 0, true);
        let b = line(1000, 0, 1000, 1000, true);
        let shape = wrapped_header(14, shape_body(), Some(2), a.len() + b.len() - 2);
        let doc = read_parts(&[&shape, &a, &b]);
        let m = &doc.models[0];
        assert_eq!(m.entities.len(), 2);
        assert_eq!(group_children(&m.entities[0]), 2);
        assert_eq!(wrapped(&doc), 1, "{:?}", doc.warnings);
    }
}
