//! New/edit/save/reopen scenarios for a direct library consumer.
use super::*;
use cadkit_core::{HAlign, VAlign};

#[test]
fn application_must_match_seed_units_and_dimension_without_implicit_conversion() {
    let blank = seed(false);
    let mut doc = document(false, vec![line()]);
    doc.units.unit = cadkit_core::LengthUnit::Meter;
    assert!(write_v8(&doc, &blank, &WriteOptions::default()).is_ok());
    doc.units.unit = cadkit_core::LengthUnit::Millimeter;
    assert!(write_v8(&doc, &blank, &WriteOptions::default()).is_err());
    doc.units.unit = cadkit_core::LengthUnit::Meter;
    doc.models[0].is_3d = true;
    assert!(write_v8(&doc, &blank, &WriteOptions::default()).is_err());
    doc.models[0].is_3d = false;
    if let EntityKind::Line { end, .. } = &mut doc.models[0].entities[0].kind {
        end.z = 0.5;
    }
    assert!(write_v8(&doc, &blank, &WriteOptions::default()).is_err());
}

#[test]
fn new_then_edited_geometry_unicode_labels_and_identifier_types() {
    for three in [false, true] {
        let mut line = line();
        line.layer = Some("Çizim".into());
        line.attributes.push(
            Attribute::new(
                "SyntheticIdentifier",
                Value::Text("00009007199254740993".into()),
            )
            .with_set("Identifiers")
            .with_invisible(true),
        );
        let mut label = Entity::new(EntityKind::Text {
            position: Point3::xy(3., 4.),
            end_point: None,
            height: 0.3,
            rotation: 0.25,
            width_factor: 1.,
            oblique: 0.,
            value: "Bağımsız bölüm – Çığ".into(),
            style: None,
            halign: HAlign::Center,
            valign: VAlign::Baseline,
            normal: Vec3::Z,
        });
        label
            .props
            .insert("dgn.text_length".into(), Value::Float(4.2));
        label.layer = Some("Etiket".into());
        let source = document(three, vec![line, label]);
        let blank = seed(three);
        let bytes = write_v8(&source, &blank, &WriteOptions::default()).unwrap();
        let mut edited = crate::read(&bytes, &ReadOptions::default()).unwrap();
        let EntityKind::Line { end, .. } = &mut edited.models[0].entities[0].kind else {
            panic!("line");
        };
        *end = Point3::new(7., 8., if three { 2. } else { 0. });
        edited.models[0].entities[0].attributes[0].value =
            Value::Text("00009007199254740994".into());
        let label = &mut edited.models[0].entities[1];
        let EntityKind::Text {
            value, position, ..
        } = &mut label.kind
        else {
            panic!("text");
        };
        *value = "Yeni bölüm – Şişli".into();
        position.x = 8.;
        label
            .props
            .insert("dgn.text_length".into(), Value::Float(3.1));
        let saved = write_v8(
            &edited,
            &bytes,
            &WriteOptions {
                clear_seed_model: true,
                ..Default::default()
            },
        )
        .unwrap();
        ::cfb::CompoundFile::open_strict(Cursor::new(&saved)).unwrap();
        let reopened = crate::read(&saved, &ReadOptions::default()).unwrap();
        assert_eq!(reopened.models[0].entities.len(), 2);
        assert_eq!(
            reopened.models[0].entities[0].kind,
            edited.models[0].entities[0].kind
        );
        assert_eq!(
            reopened.models[0].entities[0].attributes,
            edited.models[0].entities[0].attributes
        );
        assert_eq!(
            reopened.models[0].entities[1].layer,
            edited.models[0].entities[1].layer
        );
        let EntityKind::Text {
            value, position, ..
        } = &reopened.models[0].entities[1].kind
        else {
            panic!("text");
        };
        assert_eq!(value, "Yeni bölüm – Şişli");
        assert!((position.x - 8.).abs() < 1e-8);
        assert!((position.y - 4.).abs() < 1e-8);
    }
}

#[test]
fn bylayer_lineweight_resolves_explicit_native_layer_index() {
    let mut entity = line();
    entity.layer = Some("Synthetic layer".into());
    let mut source = document(false, vec![entity]);
    let mut layer = {
        let mut new_layer = cadkit_core::Layer::new("Synthetic layer")
            .with_lineweight(cadkit_core::Lineweight::Millimeters(0.25));
        new_layer.visible = false;
        new_layer.plottable = false;
        new_layer
    };
    layer.props.insert("dgn.weight".into(), Value::Int(3));
    source.layers.push(layer);
    let blank = seed(false);
    let weight = |source: &Document| {
        let bytes = write_v8(source, &blank, &WriteOptions::default()).unwrap();
        let parsed = crate::read(&bytes, &ReadOptions::default()).unwrap();
        parsed.models[0].entities[0].props["dgn.weight"].clone()
    };
    assert_eq!(weight(&source), Value::Int(3));
    source.models[0].entities[0]
        .props
        .insert("dgn.weight".into(), Value::Int(7));
    assert_eq!(weight(&source), Value::Int(7));
    source.models[0].entities[0].props.remove("dgn.weight");
    source.models[0].entities[0].lineweight = cadkit_core::Lineweight::Default;
    assert_eq!(weight(&source), Value::Int(0));
    source.models[0].entities[0].lineweight = cadkit_core::Lineweight::ByBlock;
    assert!(write_v8(&source, &blank, &WriteOptions::default()).is_err());
    source.models[0].entities[0].lineweight = cadkit_core::Lineweight::ByLayer;
    source.layers[0].props.remove("dgn.weight");
    assert!(write_v8(&source, &blank, &WriteOptions::default()).is_err());
    for invalid in [
        Value::Int(-1),
        Value::Int(32),
        Value::Int(i64::from(u32::MAX)),
        Value::Float(3.),
        Value::Text("3".into()),
    ] {
        source.layers[0].props.insert("dgn.weight".into(), invalid);
        assert!(write_v8(&source, &blank, &WriteOptions::default()).is_err());
    }
}

#[test]
fn new_levels_round_trip_display_state_without_a_seed_template() {
    let mut doc = document(false, vec![line().on_layer("Default-state")]);
    let mut layer = cadkit_core::Layer::new("Custom-state");
    layer.visible = false;
    layer.plottable = false;
    layer.frozen = true;
    layer.locked = true;
    doc.layers.push(layer);
    let bytes = write_v8(&doc, &seed(false), &WriteOptions::default()).unwrap();
    let back = crate::read(&bytes, &ReadOptions::default()).unwrap();
    for (name, state) in [
        ("Default-state", (true, true, false, false)),
        ("Custom-state", (false, false, true, true)),
    ] {
        let layer = back.layers.iter().find(|l| l.name == name).unwrap();
        assert_eq!(
            (layer.visible, layer.plottable, layer.frozen, layer.locked),
            state
        );
    }
}

#[test]
fn rsc_font_file_mapping_preserves_seed_font_identity() {
    let source = document(false, vec![Entity::text(Point3::default(), 2.0, "Example")]);
    let bytes = write_v8(&source, &seed(false), &WriteOptions::default()).unwrap();
    let options = ReadOptions::default().with_rsc_font_names([(0, "ReviewFont".into())].into());
    let mapped = crate::read(&bytes, &options).unwrap();
    assert_eq!(
        mapped.text_styles[0].font.as_deref(),
        Some("ReviewFont.shx")
    );
    assert_eq!(mapped.text_styles[0].name, "ReviewFont");
    let rewritten = write_v8(
        &mapped,
        &bytes,
        &WriteOptions::default().with_clear_seed_model(true),
    )
    .unwrap();
    let back = crate::read(&rewritten, &options).unwrap();
    assert_eq!(
        mapped.models[0].entities[0].kind,
        back.models[0].entities[0].kind
    );
    let mut renamed = mapped;
    let EntityKind::Text { style, .. } = &mut renamed.models[0].entities[0].kind else {
        panic!("text")
    };
    *style = Some("UnrelatedFont".into());
    assert!(
        write_v8(
            &renamed,
            &bytes,
            &WriteOptions::default().with_clear_seed_model(true)
        )
        .is_err()
    );
}
