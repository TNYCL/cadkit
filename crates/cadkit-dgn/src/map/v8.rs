//! V8 file -> `Document`.

use std::collections::{HashMap, HashSet};

use cadkit_core::{
    Block, Document, Format, Layer, LengthUnit, Model, ModelKind, Props, ReadOptions, Result,
    SourceInfo, Units, Value,
};

use crate::budget::Budget;
use crate::le;
use crate::map::{Item, Mapper, Node, Xf, length_unit, tree_v8_counted, unit_from_label};
use crate::native::decode_v8::{self, DEP_TAG_TARGET};
use crate::native::element::{ElementData, LevelData};
use crate::native::linkage;
use crate::native::v8::{self, ModelHeader, RawElement, V8File};
use crate::text::{self, TextDecoder};

/// Dependency application id linking a raster frame to its attachment (type 92 -> 94).
const DEP_RASTER_FRAME: u16 = 0x271b;

pub(crate) fn read(bytes: &[u8], options: &ReadOptions) -> Result<Document> {
    let mut budget = Budget::new(options.limits);
    let enc = text::encoding_for(options.fallback_codepage.as_deref());
    let file = v8::read_with(bytes, &mut budget, enc)?;
    Ok(map_file(&file, options, enc))
}

fn items<'a>(
    elements: impl Iterator<Item = &'a RawElement>,
    enc: TextDecoder,
    options: &ReadOptions,
) -> Vec<Item<'a>> {
    elements
        .map(|r| Item {
            el: decode_v8::decode_with(r, enc, &options.limits),
            raw: &r.bytes,
            offset: r.offset as u64,
        })
        .collect()
}

fn map_file(file: &V8File, options: &ReadOptions, enc: TextDecoder) -> Document {
    let mut m = Mapper::new(options.keep_raw, options.limits.max_depth);
    m.apply_options(options);
    m.v8 = true;
    let named = items(
        file.named_pages.iter().flat_map(|p| p.elements.iter()),
        enc,
        options,
    );

    // File-level tables.
    let mut levels: Vec<(LevelData, Option<decode_v8::LevelSymbology>)> = Vec::new();
    for it in &named {
        match &it.el.data {
            ElementData::Level(l) => levels.push((l.clone(), decode_v8::level_symbology(it.raw))),
            ElementData::Font { number, name } if !name.is_empty() => {
                m.fonts.insert(*number, name.clone());
            }
            ElementData::TagSet(ts) => {
                if let Some(id) = it.el.header.id {
                    m.tag_sets.insert(id, ts.clone());
                }
            }
            ElementData::ColorTable { colors } => {
                for (dst, src) in m.palette.iter_mut().zip(colors.iter()) {
                    *dst = *src;
                }
            }
            _ => {}
        }
    }
    let mut layers = Vec::new();
    // Levels first seen after the table starts repeating: MicroStation does not show them,
    // so they become layers only if an element references them (FORMAT_NOTES, level table).
    let mut late: HashMap<u32, Layer> = HashMap::new();
    let mut names: HashSet<String> = HashSet::new();
    let mut seen: HashSet<u32> = HashSet::new();
    let mut repeating = false;
    for (l, symbology) in &levels {
        if !seen.insert(l.id) {
            // First entry per id wins; later copies are ignored.
            repeating = true;
            continue;
        }
        let name = crate::level_names::assign(l.name.as_deref(), l.id, &mut names);
        m.levels.insert(l.id, name.clone());
        let mut props = Props::new();
        props.insert("dgn.level_flags".into(), Value::Int(i64::from(l.flags)));
        if l.parent != u32::MAX {
            props.insert("dgn.parent_level".into(), Value::Int(i64::from(l.parent)));
        }
        if let Some(s) = symbology {
            props.insert("dgn.color_index".into(), Value::Int(i64::from(s.color)));
            // Weak evidence only: kept raw, not mapped to the layer's lineweight / linetype
            // and not under `dgn.weight` / `dgn.style`, which the writer interprets.
            props.insert(
                "dgn.level_weight_raw".into(),
                Value::Int(i64::from(s.weight_raw)),
            );
            props.insert(
                "dgn.level_style_raw".into(),
                Value::Int(i64::from(s.style_raw)),
            );
        }
        let layer = {
            let mut layer = Layer::new(name).with_id(u64::from(l.id)).with_props(props);
            layer.visible = l.flags & 0x0020_0000 != 0;
            layer.frozen = l.flags & 0x4000_0000 != 0;
            layer.plottable = l.flags & 0x0040_0000 != 0;
            // Locking sets 0x1010_0000; 0x1000_0000 is taken as the lock bit.
            layer.locked = l.flags & 0x1000_0000 != 0;
            layer.description = l.description.clone();
            // The palette (file color table) is complete here: tables were read above.
            if let Some(s) = symbology.filter(|s| s.color <= 255) {
                layer.color = m.color(s.color);
            }
            layer
        };
        if repeating {
            late.insert(l.id, layer);
        } else {
            layers.push(layer);
        }
    }

    // Units come from the first model with a header; other models are rescaled into them.
    let first = file.models.iter().find_map(|md| md.header.as_ref());
    let (units, doc_mpu) = units_of(first);

    // Shared cell definitions are file-level; their geometry is origin-relative.
    let def_xf = first
        .map_or(
            Xf {
                origin: [0.0; 3],
                scale: 1.0,
            },
            |h| xf_of(h, doc_mpu),
        )
        .relative();
    let named_tree = tree(&mut m, &named, options.limits.max_depth);
    let mut blocks: Vec<Block> = Vec::new();
    let mut block_names: HashSet<String> = HashSet::new();
    for node in &named_tree {
        let Some(it) = named.get(node.idx) else {
            continue;
        };
        let ElementData::SharedCellDefinition(c) = &it.el.data else {
            continue;
        };
        let base = linkage::string(&it.el.linkages, 1)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("DGN_SHARED_CELL_{}", it.el.header.id.unwrap_or(0)));
        let name = if block_names.contains(&base) {
            format!("{base}#{}", it.el.header.id.unwrap_or(0))
        } else {
            base
        };
        block_names.insert(name.clone());
        let entities = node
            .children
            .iter()
            .filter_map(|ch| m.entity(&named, ch, &def_xf, 1))
            .collect();
        let mut props = Props::new();
        props.insert("dgn.type".into(), Value::Int(34));
        props.insert(
            "dgn.matrix".into(),
            Value::List(c.matrix.iter().map(|v| Value::Float(*v)).collect()),
        );
        blocks.push({
            let mut block = Block::new(name)
                .with_base_point(def_xf.pt(c.origin))
                .with_entities(entities)
                .with_props(props);
            block.id = it.el.header.id;
            block.description = linkage::string(&it.el.linkages, 2);
            block
        });
    }

    let mut models = Vec::new();
    for md in &file.models {
        let header = md.header.as_ref();
        let xf = header.map_or(
            Xf {
                origin: [0.0; 3],
                scale: 1.0,
            },
            |h| xf_of(h, doc_mpu),
        );
        // XAttributes by element id.
        m.xattributes.clear();
        for rec in md.graphic_aux.iter().flat_map(|p| p.records.iter()) {
            m.xattributes
                .entry(rec.element_id)
                .or_default()
                .push(rec.kind);
        }
        // Raster attachments: 90 holds the file, 92 links a frame (94) to a 90.
        let control = items(
            md.control_pages.iter().flat_map(|p| p.elements.iter()),
            enc,
            options,
        );
        let mut references: HashMap<u64, (Option<String>, Option<String>)> = HashMap::new();
        for it in &control {
            if let (
                ElementData::RasterReference {
                    file_name,
                    full_path,
                },
                Some(id),
            ) = (&it.el.data, it.el.header.id)
            {
                references.insert(id, (file_name.clone(), full_path.clone()));
            }
        }
        m.raster_paths.clear();
        for it in &control {
            if it.el.header.type_code != 92 {
                continue;
            }
            if let (Some(frame), Some(reference)) = (
                linkage::dependency_root(&it.el.linkages, DEP_RASTER_FRAME),
                le::u64_at(it.raw, 0x30),
            ) && let Some(paths) = references.get(&reference)
            {
                m.raster_paths.insert(frame, paths.clone());
            }
        }

        let graphic = items(
            md.graphic_pages.iter().flat_map(|p| p.elements.iter()),
            enc,
            options,
        );
        m.pending_tags.clear();
        m.attached.clear();
        for (i, it) in graphic.iter().enumerate() {
            if let ElementData::Tag(t) = &it.el.data
                && let Some(target) = t.target.filter(|&tg| Some(tg) != it.el.header.id)
            {
                let attr = m.attribute(t, &it.el.header, &xf);
                m.pending_tags.entry(target).or_default().push((i, attr));
                m.attached.insert(i);
            }
        }
        let tree = tree(&mut m, &graphic, options.limits.max_depth);
        let mut entities = Vec::with_capacity(tree.len());
        for node in &tree {
            if m.attached.contains(&node.idx) {
                continue;
            }
            if let Some(e) = m.entity(&graphic, node, &xf, 0) {
                entities.push(e);
            }
        }
        // Tags whose target was not found stay visible as standalone entities.
        let mut leftovers: Vec<usize> = m
            .pending_tags
            .drain()
            .flat_map(|(_, v)| v.into_iter().map(|(i, _)| i))
            .collect();
        leftovers.sort_unstable();
        if !leftovers.is_empty() {
            let n = leftovers.len();
            m.warn(
                "dgn.tag_target_missing",
                format!("{n} tags reference elements that were not found"),
                None,
                None,
            );
        }
        for i in leftovers {
            m.attached.remove(&i);
            if let Some(e) = m.entity(
                &graphic,
                &Node {
                    idx: i,
                    children: Vec::new(),
                },
                &xf,
                0,
            ) {
                entities.push(e);
            }
        }
        let tags = graphic
            .iter()
            .filter(|it| matches!(it.el.data, ElementData::Tag(_)))
            .count();
        let linked = graphic
            .iter()
            .filter(|it| linkage::dependency_root(&it.el.linkages, DEP_TAG_TARGET).is_some())
            .count();

        let index = md.index_entry.as_ref();
        let name = index
            .map(|e| e.name.clone())
            .filter(|n| !n.is_empty())
            .or_else(|| header.and_then(|h| h.name.clone()))
            .unwrap_or_else(|| md.storage.clone());
        let mut props = Props::new();
        props.insert("dgn.storage".into(), Value::Text(md.storage.clone()));
        if let Some(e) = index {
            props.insert(
                "dgn.model_number".into(),
                Value::Int(i64::from(e.model_number)),
            );
            props.insert(
                "dgn.model_index_flags".into(),
                Value::Int(i64::from(e.flags)),
            );
            if !e.description.is_empty() {
                props.insert("dgn.description".into(), Value::Text(e.description.clone()));
            }
        }
        if let Some(h) = header {
            props.insert("dgn.uor_per_master".into(), Value::Float(h.uor_per_master));
            props.insert(
                "dgn.global_origin".into(),
                Value::List(h.global_origin.iter().map(|v| Value::Float(*v)).collect()),
            );
            props.insert(
                "dgn.model_type_word".into(),
                Value::Int(i64::from(h.type_word)),
            );
            if let Some(l) = &h.master.label {
                props.insert("dgn.master_unit".into(), Value::Text(l.clone()));
            }
            if let Some(l) = &h.sub.label {
                props.insert("dgn.sub_unit".into(), Value::Text(l.clone()));
            }
            if (xf.scale * h.uor_per_master - 1.0).abs() > 1e-12 {
                props.insert(
                    "dgn.rescaled_to_document_units".into(),
                    Value::Float(xf.scale * h.uor_per_master),
                );
            }
        }
        props.insert("dgn.element_count".into(), Value::Int(graphic.len() as i64));
        props.insert("dgn.tag_count".into(), Value::Int(tags as i64));
        props.insert("dgn.tags_with_target".into(), Value::Int(linked as i64));
        props.insert(
            "dgn.control_element_count".into(),
            Value::Int(control.len() as i64),
        );
        let is_3d = header.map_or_else(|| graphic.iter().any(|it| it.el.header.is_3d), |h| h.is_3d);
        let id = md.storage.trim_start_matches('#').parse::<u64>().ok();
        models.push({
            let mut model = Model::new(name, ModelKind::Model)
                .with_is_3d(is_3d)
                .with_entities(entities)
                .with_props(props);
            model.id = id;
            model
        });
    }

    // Layers for levels referenced without a table entry.
    let declared: HashSet<u32> = levels
        .iter()
        .map(|(l, _)| l.id)
        .filter(|id| !late.contains_key(id))
        .collect();
    for id in m.used_levels.clone() {
        if declared.contains(&id) {
            continue;
        }
        if let Some(layer) = late.remove(&id) {
            layers.push(layer);
            continue;
        }
        let name = m.level_name(id);
        if names.insert(name.clone()) {
            layers.push(Layer::new(name).with_id(u64::from(id)));
        }
    }

    let mut props = Props::new();
    props.insert(
        "dgn.cfb_version".into(),
        Value::Int(i64::from(file.cfb_version)),
    );
    props.insert(
        "dgn.stream_count".into(),
        Value::Int(file.streams.len() as i64),
    );
    props.insert(
        "dgn.named_element_count".into(),
        Value::Int(named.len() as i64),
    );
    props.insert(
        "dgn.tag_set_count".into(),
        Value::Int(m.tag_sets.len() as i64),
    );
    if let Some(sets) = m.tag_sets_value() {
        props.insert("dgn.tag_sets".into(), sets);
    }
    if let Some(cp) = file.summary.codepage {
        props.insert("dgn.summary_codepage".into(), Value::Int(i64::from(cp)));
    }
    if let Some(h) = first
        && let (Some(mm), Some(sm)) = (h.master.meters(), h.sub.meters())
    {
        props.insert("dgn.sub_units_per_master".into(), Value::Float(mm / sm));
    }
    let text_styles = m.text_styles();
    let linetypes = m.linetypes(doc_mpu);
    let mut warnings = file.warnings.clone();
    warnings.extend(m.finish_warnings());
    {
        let mut doc = Document::default();
        doc.source = {
            let mut source =
                SourceInfo::new(Format::DgnV8, "V8").with_codepage(enc.name().to_ascii_lowercase());
            source.application = file.summary.application.clone();
            source
        };
        doc.units = units;
        doc.layers = layers;
        doc.linetypes = linetypes;
        doc.text_styles = text_styles;
        doc.blocks = blocks;
        doc.models = models;
        doc.props = props;
        doc.warnings = warnings;
        doc
    }
}

/// The element hierarchy; chains and shapes closed before their declared count are noted.
fn tree(m: &mut Mapper, items: &[Item<'_>], max_depth: u32) -> Vec<Node> {
    let (roots, closed_early) = tree_v8_counted(items, max_depth);
    for _ in 0..closed_early {
        m.note("dgn.complex_count", || {
            "complex chain or shape declared more components than it stores; the next chain \
             or shape header closed it"
                .into()
        });
    }
    roots
}

/// Document units from a model header: the master unit definition, else its label.
pub(crate) fn units_of(h: Option<&ModelHeader>) -> (Units, Option<f64>) {
    let Some(h) = h else {
        return (Units::default(), None);
    };
    if let Some(m) = h.master.meters() {
        return (Units::new(length_unit(m)).with_meters_per_unit(m), Some(m));
    }
    if let Some((unit, m)) = h.master.label.as_deref().and_then(unit_from_label) {
        return (Units::new(unit).with_meters_per_unit(m), Some(m));
    }
    (Units::new(LengthUnit::Unitless), None)
}

/// UOR -> document units for one model.
fn xf_of(h: &ModelHeader, doc_mpu: Option<f64>) -> Xf {
    let mut scale = 1.0 / h.uor_per_master;
    if let (Some(doc), Some(model)) = (doc_mpu, h.master.meters()) {
        let factor = model / doc;
        if factor.is_finite() && factor > 0.0 {
            scale *= factor;
        }
    }
    Xf {
        origin: h.global_origin,
        scale,
    }
}

#[cfg(test)]
mod tests {
    use cadkit_core::{Color, EntityKind, ReadOptions};

    use crate::cfb::tests::build;
    use crate::native::decode_v8::tests::{f64s, header};
    use crate::native::v8::tests::{element, model_header_stream, page};
    use crate::zlib;

    fn string_linkage(id: u32, text: &str) -> Vec<u8> {
        let mut payload = text.as_bytes().to_vec();
        payload.push(0);
        string_linkage_bytes(id, &payload)
    }

    fn string_linkage_bytes(id: u32, payload: &[u8]) -> Vec<u8> {
        let total = (12 + payload.len()).div_ceil(2) * 2;
        let mut l = vec![(total / 2 - 1) as u8, 0x10, 0xd2, 0x56];
        l.extend_from_slice(&id.to_le_bytes());
        l.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        l.extend_from_slice(payload);
        l.resize(total, 0);
        l
    }

    /// `ff fe` + UTF-16LE + NUL unit.
    fn bom_utf16(text: &str) -> Vec<u8> {
        let mut b = vec![0xff, 0xfe];
        b.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        b.extend_from_slice(&[0, 0]);
        b
    }

    #[test]
    fn byte_order_marked_level_and_model_names_decode_as_utf16() {
        // Model index name with a BOM; levels named `ff fe` + UTF-16 (Cyrillic, Turkish,
        // ASCII), one `ff fe 01 00` marked 8-bit name, one plain name.
        let mut mix = Vec::new();
        for v in [0xaa00_ba11u32, 4, 1, 0] {
            mix.extend_from_slice(&v.to_le_bytes());
        }
        let name: Vec<u8> = bom_utf16("Модель")[..14].to_vec();
        mix.extend_from_slice(&0x0001_0000u32.to_le_bytes());
        mix.extend_from_slice(&0u32.to_le_bytes());
        mix.extend_from_slice(&0u64.to_le_bytes());
        mix.extend_from_slice(&((32 + name.len()) as u16).to_le_bytes());
        mix.extend_from_slice(&(name.len() as u16).to_le_bytes());
        mix.extend_from_slice(&[0; 12]);
        mix.extend_from_slice(&name);
        let names: [(u32, Vec<u8>); 5] = [
            (1, bom_utf16("Стены")),
            (2, bom_utf16("Duvar İç Çizgi")),
            (3, bom_utf16("- (7)")),
            (4, vec![0xff, 0xfe, 1, 0, b'C', 0xe9, b'l']),
            (5, b"Default".to_vec()),
        ];
        let mut records = vec![element(
            0x2000_0060,
            &record(1, 30, &5u32.to_le_bytes()),
            &[],
        )];
        for (id, payload) in &names {
            let mut lvl = id.to_le_bytes().to_vec();
            lvl.extend_from_slice(&u32::MAX.to_le_bytes());
            lvl.resize(0x48, 0);
            records.push(element(
                0x4000_005f,
                &record(1, 40 + u64::from(*id), &lvl),
                &string_linkage_bytes(1, payload),
            ));
        }
        let mut line = header(3, 10, 0, 3);
        line.extend(f64s(&[0.0, 0.0, 1000.0, 1000.0]));
        let mut h = vec![0u8; 0x14];
        h.extend_from_slice(&zlib::compress(&[0u8; 64]));
        let bytes = build(&[
            ("Dgn~H", h),
            ("Dgn^Ix/Dgn~Mix", zlib::compress(&mix)),
            (
                "Dgn-Md/#000000/Dgn~Mh",
                model_header_stream(false, 1000.0, "Model A"),
            ),
            ("Dgn-Md/#000000/Dgn^G/$1", page(&[element(3, &line, &[])])),
            ("Dgn^Nm/$1", page(&records)),
        ]);
        let doc = crate::read(&bytes, &ReadOptions::default()).unwrap();
        assert_eq!(doc.models[0].name, "Модель");
        let mut layers: Vec<(Option<u64>, &str)> =
            doc.layers.iter().map(|l| (l.id, l.name.as_str())).collect();
        layers.sort_unstable();
        assert_eq!(
            layers,
            vec![
                (Some(1), "Стены"),
                (Some(2), "Duvar İç Çizgi"),
                (Some(3), "- (7)"),
                (Some(4), "Cél"),
                (Some(5), "Default"),
            ]
        );
        assert_eq!(doc.models[0].entities[0].layer.as_deref(), Some("- (7)"));
    }

    fn dependency(app: u16, root_type: u8, id: u64) -> Vec<u8> {
        let mut l = vec![0, 0x10, 0xd0, 0x56];
        l.extend_from_slice(&app.to_le_bytes());
        l.extend_from_slice(&[1, 0, 0, root_type, 1, 0]);
        if root_type != 2 {
            l.extend_from_slice(&[0; 8]);
        }
        l.extend_from_slice(&id.to_le_bytes());
        l.extend_from_slice(&[0; 4]);
        l[0] = (l.len() / 2 - 1) as u8;
        l
    }

    /// Element body from 0x0c for non-graphic records: level/table slot, id, then `rest`.
    fn record(slot: u32, id: u64, rest_from_0x20: &[u8]) -> Vec<u8> {
        let mut b = slot.to_le_bytes().to_vec();
        b.extend_from_slice(&id.to_le_bytes());
        b.extend_from_slice(&[0; 8]);
        b.extend_from_slice(rest_from_0x20);
        b
    }

    fn synthetic_v8() -> Vec<u8> {
        synthetic_v8_levels(&[(5, 0, "Walls")])
    }

    /// `synthetic_v8` with the given level table entries `(id, flags, name)`.
    fn synthetic_v8_levels(levels: &[(u32, u32, &str)]) -> Vec<u8> {
        // Model index with one model "Model A".
        let mut mix = Vec::new();
        for v in [0xaa00_ba11u32, 4, 1, 0] {
            mix.extend_from_slice(&v.to_le_bytes());
        }
        let name: Vec<u8> = "Model A"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        mix.extend_from_slice(&0x0001_0000u32.to_le_bytes());
        mix.extend_from_slice(&0u32.to_le_bytes());
        mix.extend_from_slice(&0u64.to_le_bytes());
        mix.extend_from_slice(&((32 + name.len()) as u16).to_le_bytes());
        mix.extend_from_slice(&(name.len() as u16).to_le_bytes());
        mix.extend_from_slice(&[0; 12]);
        mix.extend_from_slice(&name);

        // A 2D line on level 5, color 3, and a hidden tag pointing at it.
        let mut line = header(5, 10, 0, 3);
        line.extend(f64s(&[5.0, 5.0, 1005.0, 2005.0]));
        let mut tag = header(5, 11, 0x0080, 0);
        tag.resize(0x140 - 0x0c, 0);
        tag[0xd0 - 0x0c..0xd4 - 0x0c].copy_from_slice(&[1, 0, 1, 0]);
        tag[0x138 - 0x0c..0x13c - 0x0c].copy_from_slice(&4u32.to_le_bytes());
        tag.extend_from_slice(b"101\0");
        let mut links = dependency(0x2717, 2, 20);
        links.extend(dependency(0x2710, 10, 10));
        let graphic = page(&[element(3, &line, &[]), element(37, &tag, &links)]);

        // File-level tables: level table (default "Walls", id 5) and tag set "Room".
        let table = element(0x2000_0060, &record(1, 30, &1u32.to_le_bytes()), &[]);
        let mut named_elements = vec![table];
        for (k, (id, flags, name)) in levels.iter().enumerate() {
            let mut lvl = id.to_le_bytes().to_vec();
            lvl.extend_from_slice(&u32::MAX.to_le_bytes());
            lvl.extend_from_slice(&flags.to_le_bytes());
            lvl.resize(0x48, 0);
            named_elements.push(element(
                0x4000_005f,
                &record(1, 31 + k as u64 * 100, &lvl),
                &string_linkage(1, name),
            ));
        }
        let mut defs = Vec::new();
        defs.extend_from_slice(b"Number");
        defs.push(0);
        defs.extend_from_slice(&1u16.to_le_bytes());
        defs.push(0);
        defs.extend_from_slice(&1u16.to_le_bytes());
        defs.extend_from_slice(&[0; 5]);
        defs.push(0);
        let mut set = vec![0u8; 8];
        set.extend_from_slice(b"teSt");
        set.extend_from_slice(&[0; 8]);
        set.extend_from_slice(&(defs.len() as u32).to_le_bytes());
        set.extend_from_slice(&(defs.len() as u32).to_le_bytes());
        set.extend_from_slice(&defs);
        let tagset = element(
            0x2000_0027,
            &record(0, 20, &set),
            &string_linkage(1, "Room"),
        );
        named_elements.push(tagset);
        let named = page(&named_elements);

        let mut h = vec![0u8; 0x14];
        h.extend_from_slice(&zlib::compress(&[0u8; 64]));
        build(&[
            ("Dgn~H", h),
            ("Dgn~S", vec![0xff; 32]),
            ("Dgn^Ix/Dgn~Mix", zlib::compress(&mix)),
            (
                "Dgn-Md/#000000/Dgn~Mh",
                model_header_stream(false, 1000.0, "Model A"),
            ),
            ("Dgn-Md/#000000/Dgn^G/$1", graphic),
            ("Dgn^Nm/$1", named),
        ])
    }

    #[test]
    fn synthetic_file_maps_levels_tags_and_units() {
        let bytes = synthetic_v8();
        assert!(crate::sniff(&bytes));
        let doc = crate::read(&bytes, &ReadOptions::default()).unwrap();
        assert!(doc.warnings.is_empty(), "{:?}", doc.warnings);
        assert_eq!(doc.units.meters_per_unit, Some(1.0));
        assert_eq!(doc.models.len(), 1);
        let m = &doc.models[0];
        assert_eq!(m.name, "Model A");
        assert!(!m.is_3d);
        assert_eq!(m.entities.len(), 1, "the tag is attached, not drawn");
        let line = &m.entities[0];
        assert_eq!(line.layer.as_deref(), Some("Walls"));
        assert_eq!(line.color, Color::Rgb { r: 255, g: 0, b: 0 });
        // (uor - global origin 5) / 1000 UOR per master.
        let EntityKind::Line { start, end } = line.kind else {
            panic!("{:?}", line.kind)
        };
        assert_eq!((start.x, start.y, end.x, end.y), (0.0, 0.005, 1.0, 2.005));
        assert_eq!(line.attributes.len(), 1);
        let a = &line.attributes[0];
        assert_eq!(a.tag, "Number");
        assert_eq!(a.set.as_deref(), Some("Room"));
        assert_eq!(a.value, cadkit_core::Value::Text("101".into()));
        assert!(a.invisible);
        assert!(
            doc.layers
                .iter()
                .any(|l| l.name == "Walls" && l.id == Some(5))
        );
    }

    fn layer_summary(doc: &cadkit_core::Document) -> Vec<(Option<u64>, String)> {
        doc.layers.iter().map(|l| (l.id, l.name.clone())).collect()
    }

    #[test]
    fn repeated_level_table_keeps_first_entry_and_drops_unused_late_ids() {
        let bytes = synthetic_v8_levels(&[
            (5, 0, "Walls"),
            (6, 0, "Doors"),
            (5, 0, "Walls copy"),
            (6, 0, "Doors"),
            (7, 0, "Late"),
        ]);
        let doc = crate::read(&bytes, &ReadOptions::default()).unwrap();
        assert_eq!(
            layer_summary(&doc),
            [(Some(5), "Walls".into()), (Some(6), "Doors".into())]
        );
        assert_eq!(doc.models[0].entities[0].layer.as_deref(), Some("Walls"));
    }

    #[test]
    fn late_level_id_is_kept_when_used() {
        let bytes = synthetic_v8_levels(&[(6, 0, "Doors"), (6, 0, "Doors"), (5, 0, "Walls")]);
        let doc = crate::read(&bytes, &ReadOptions::default()).unwrap();
        assert_eq!(
            layer_summary(&doc),
            [(Some(6), "Doors".into()), (Some(5), "Walls".into())]
        );
        assert_eq!(doc.models[0].entities[0].layer.as_deref(), Some("Walls"));
    }

    #[test]
    fn level_flags_map_to_layer_states() {
        let bytes = synthetic_v8_levels(&[(5, 0x0060_0000, "On"), (6, 0x5010_0000, "Off")]);
        let doc = crate::read(&bytes, &ReadOptions::default()).unwrap();
        let on = &doc.layers[0];
        assert!(on.visible && on.plottable && !on.frozen && !on.locked);
        let off = &doc.layers[1];
        assert!(!off.visible && !off.plottable && off.frozen && off.locked);
        assert_eq!(
            off.props.get("dgn.level_flags"),
            Some(&cadkit_core::Value::Int(0x5010_0000))
        );
    }

    /// The two corpus records behind `dgn.decode_failed.type_6` and `dgn.tag_target_missing`:
    /// a one-vertex 3D shape, and a tag whose target dependency (app `0x2710`, root type 9,
    /// 56 bytes) holds the all-ones id, a target that is absent rather than unresolved.
    #[test]
    fn one_vertex_shapes_are_points_and_null_tag_targets_stay_standalone() {
        let mut shape = header(5, 10, 0x0e00, 3);
        body_range(&mut shape, [1005, 2000, 3000], [1, 1, 1]);
        shape.extend(&1u32.to_le_bytes());
        shape.extend(&[0u8; 4]);
        shape.extend(f64s(&[1005.0, 2000.0, 3000.0]));
        let mut tag = header(5, 11, 0x0e00, 0);
        tag.resize(0x140 - 0x0c, 0);
        tag[0xd0 - 0x0c..0xd4 - 0x0c].copy_from_slice(&[1, 0, 1, 0]);
        tag[0x138 - 0x0c..0x13c - 0x0c].copy_from_slice(&4u32.to_le_bytes());
        tag.extend_from_slice(b"101\0");
        let mut links = dependency(0x2717, 2, 20);
        // 0x1b words follow the first: app 0x2710, value 1, copy option 2, root type 9,
        // one root; the root's first half is `01 00 00 00 00 00 01 00` in every corpus tag,
        // its second half the target id, here all ones; zero padding to 56 bytes.
        let mut target = vec![0x1b, 0x10, 0xd0, 0x56, 0x10, 0x27, 1, 0, 2, 9, 1, 0];
        target.extend_from_slice(&[1, 0, 0, 0, 0, 0, 1, 0]);
        target.extend_from_slice(&u64::MAX.to_le_bytes());
        target.resize(56, 0);
        links.extend(target);
        let graphic = page(&[element(6, &shape, &[]), element(37, &tag, &links)]);
        let mut h = vec![0u8; 0x14];
        h.extend_from_slice(&zlib::compress(&[0u8; 64]));
        let bytes = build(&[
            ("Dgn~H", h),
            (
                "Dgn-Md/#000000/Dgn~Mh",
                model_header_stream(true, 1000.0, "M"),
            ),
            ("Dgn-Md/#000000/Dgn^G/$1", graphic),
        ]);
        let doc = crate::read(&bytes, &ReadOptions::default()).unwrap();
        let codes: Vec<&str> = doc.warnings.iter().map(|w| w.code.as_str()).collect();
        assert!(
            !codes.iter().any(|c| c.starts_with("dgn.decode_failed")),
            "{codes:?}"
        );
        assert!(codes.contains(&"dgn.tag_target_missing"), "{codes:?}");
        let entities = &doc.models[0].entities;
        assert_eq!(entities.len(), 2);
        let EntityKind::Point { position } = entities[0].kind else {
            panic!("{:?}", entities[0].kind)
        };
        assert!((position.x - 1.0).abs() < 1e-9 && (position.y - 2.0).abs() < 1e-9);
        assert_eq!(
            entities[0].props.get("dgn.type"),
            Some(&cadkit_core::Value::Int(6))
        );
        assert!(entities[0].attributes.is_empty());
        assert!(matches!(
            &entities[1].kind,
            EntityKind::Unknown { type_name } if type_name == "dgn.type_37"
        ));
        assert_eq!(entities[1].attributes.len(), 1);
    }

    /// Writes the range of a display header body (from `0x0c`): low corner and extent, UOR.
    fn body_range(body: &mut [u8], low: [i64; 3], extent: [i64; 3]) {
        for (i, v) in low.into_iter().chain(extent).enumerate() {
            let o = 0x38 - 0x0c + 8 * i;
            body[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
    }

    #[test]
    fn repeated_ids_do_not_amplify_xattributes() {
        // 40 lines that all claim element id 10, and 200 XAttribute records for id 10.
        let mut line = header(5, 10, 0, 3);
        line.extend(f64s(&[0.0, 0.0, 10.0, 10.0]));
        let lines: Vec<Vec<u8>> = (0..40).map(|_| element(3, &line, &[])).collect();
        let mut aux = Vec::new();
        for k in 0..200u32 {
            aux.extend_from_slice(&0xa11b_u32.to_le_bytes());
            aux.extend_from_slice(&4u32.to_le_bytes());
            aux.extend_from_slice(&(0xaa + k).to_le_bytes());
            aux.extend_from_slice(&0u32.to_le_bytes());
            aux.extend_from_slice(&10u64.to_le_bytes());
            aux.extend_from_slice(&0u32.to_le_bytes());
            aux.extend_from_slice(&[1, 2, 3, 4]);
        }
        let mut aux_page = Vec::new();
        for v in [200u32, 2, 1, 200] {
            aux_page.extend_from_slice(&v.to_le_bytes());
        }
        aux_page.extend_from_slice(&zlib::compress(&aux));
        let mut h = vec![0u8; 0x14];
        h.extend_from_slice(&zlib::compress(&[0u8; 64]));
        let bytes = build(&[
            ("Dgn~H", h),
            (
                "Dgn-Md/#000000/Dgn~Mh",
                model_header_stream(false, 1000.0, "M"),
            ),
            ("Dgn-Md/#000000/Dgn^G/$1", page(&lines)),
            ("Dgn-Md/#000000/Dgn^GA/$1", aux_page),
        ]);
        let doc = crate::read(&bytes, &ReadOptions::default()).unwrap();
        let entities = &doc.models[0].entities;
        assert_eq!(entities.len(), 40);
        let carrying: Vec<_> = entities
            .iter()
            .filter(|e| e.props.contains_key("dgn.xattribute_count"))
            .collect();
        assert_eq!(carrying.len(), 1, "attached once per id");
        let e = carrying[0];
        assert_eq!(
            e.props.get("dgn.xattribute_count"),
            Some(&cadkit_core::Value::Int(200))
        );
        let Some(cadkit_core::Value::List(kinds)) = e.props.get("dgn.xattribute_kinds") else {
            panic!()
        };
        assert_eq!(kinds.len(), 64, "kind list is capped");
    }

    #[test]
    fn other_compound_files_are_not_dgn() {
        let doc = build(&[
            ("WordDocument", vec![1, 2, 3]),
            ("\u{5}SummaryInformation", vec![0; 48]),
        ]);
        assert!(!crate::sniff(&doc));
        assert!(crate::read(&doc, &ReadOptions::default()).is_err());
    }
}
