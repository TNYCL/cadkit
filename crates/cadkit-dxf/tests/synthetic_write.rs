//! Writer behaviour on a synthetic document that uses every entity kind.
#![allow(clippy::field_reassign_with_default)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::print_stdout
)]
mod common;

use cadkit_core::geom_ops::arbitrary_axes;
use cadkit_core::*;
use cadkit_dxf::DxfVersion;
use common::*;

const ALL: [DxfVersion; 7] = [
    DxfVersion::R12,
    DxfVersion::R2000,
    DxfVersion::R2004,
    DxfVersion::R2007,
    DxfVersion::R2010,
    DxfVersion::R2013,
    DxfVersion::R2018,
];

fn p(x: f64, y: f64, z: f64) -> Point3 {
    Point3::new(x, y, z)
}

fn on_layer(mut e: Entity, layer: &str) -> Entity {
    e.layer = Some(layer.to_owned());
    e
}

fn vtx(x: f64, y: f64, z: f64, bulge: f64, w0: f64, w1: f64) -> Vertex {
    Vertex {
        position: p(x, y, z),
        bulge,
        start_width: w0,
        end_width: w1,
    }
}

/// A tilted extrusion direction and the OCS -> WCS mapping of the arbitrary axis algorithm.
fn tilted() -> (Vec3, impl Fn(Point3) -> Point3) {
    let n = Vec3::new(1.0, 1.0, 1.0);
    let (ax, ay, az) = arbitrary_axes(n);
    (n, move |q: Point3| {
        Point3::new(
            ax.x * q.x + ay.x * q.y + az.x * q.z,
            ax.y * q.x + ay.y * q.y + az.y * q.z,
            ax.z * q.x + ay.z * q.y + az.z * q.z,
        )
    })
}

/// A document with every kind of entity; `sample_models()` lists the entities that must
/// survive a round trip unchanged.
fn sample_doc() -> Document {
    let mut doc = {
        let mut doc = Document::default();
        doc.units = Units::new(LengthUnit::Millimeter).with_meters_per_unit(0.001);
        doc
    };
    doc.layers = vec![
        Layer::new("0")
            .with_color(Color::Aci { index: 7 })
            .with_lineweight(Lineweight::Default),
        Layer::new("Walls")
            .with_color(Color::Aci { index: 1 })
            .with_linetype("DASHED")
            .with_lineweight(Lineweight::Millimeters(0.5)),
        Layer::new("Frozen")
            .with_color(Color::Rgb {
                r: 10,
                g: 200,
                b: 30,
            })
            .with_visible(false)
            .with_frozen(true)
            .with_locked(true)
            .with_plottable(false)
            .with_lineweight(Lineweight::Default),
        Layer::new("\u{c7}al\u{131}\u{15f}ma")
            .with_color(Color::Aci { index: 3 })
            .with_lineweight(Lineweight::Default),
    ];
    doc.linetypes =
        vec![Linetype::new("DASHED", vec![12.5, -6.25]).with_description("Dashed __ __")];
    doc.text_styles = vec![
        TextStyle::new("Standard")
            .with_font("arial.ttf")
            .with_width_factor(1.0),
        TextStyle::new("Narrow")
            .with_font("romans.shx")
            .with_height(2.5)
            .with_width_factor(0.8)
            .with_oblique(0.2),
    ];

    let mut door = Block::new("Door").with_base_point(p(1.0, 2.0, 0.0));
    door.entities.push(on_layer(
        Entity::new(EntityKind::Line {
            start: p(0.0, 0.0, 0.0),
            end: p(10.0, 0.0, 0.0),
        }),
        "Walls",
    ));
    door.entities.push(Entity::new(EntityKind::Circle {
        center: p(5.0, 0.0, 0.0),
        radius: 2.0,
        normal: Vec3::Z,
    }));
    let mut attdef = Entity::new(EntityKind::Unknown {
        type_name: "dxf.ATTDEF".into(),
    });
    for (k, v) in [
        ("dxf.attdef.tag", Value::Text("TAG".into())),
        ("dxf.attdef.prompt", Value::Text("Enter".into())),
        ("dxf.attdef.default", Value::Text("def".into())),
        (
            "dxf.attdef.position",
            Value::List(vec![
                Value::Float(1.0),
                Value::Float(2.0),
                Value::Float(0.0),
            ]),
        ),
        ("dxf.attdef.height", Value::Float(2.0)),
        ("dxf.attdef.flags", Value::Int(0)),
    ] {
        attdef.props.insert(k.into(), v);
    }
    door.entities.push(attdef);
    doc.blocks.push(door);
    doc.blocks.push(
        Block::new("*U1").with_entities(vec![Entity::new(EntityKind::Point {
            position: p(1.0, 1.0, 0.0),
        })]),
    );

    let model = Model::new("Model", ModelKind::Model).with_entities(model_entities());
    let mut sheet_a = Model::new("Sheet A", ModelKind::Layout);
    sheet_a.entities.push(Entity::new(EntityKind::Viewport {
        center: p(148.0, 105.0, 0.0),
        width: 200.0,
        height: 150.0,
        view_center: p(50.0, 40.0, 0.0),
        view_height: 120.0,
    }));
    sheet_a.entities.push(on_layer(
        Entity::new(EntityKind::Text {
            position: p(10.0, 10.0, 0.0),
            end_point: None,
            height: 5.0,
            rotation: 0.0,
            width_factor: 1.0,
            oblique: 0.0,
            value: "Sheet title".into(),
            style: None,
            halign: HAlign::Left,
            valign: VAlign::Baseline,
            normal: Vec3::Z,
        }),
        "Walls",
    ));
    let sheet_b = Model::new("Sheet B", ModelKind::Layout).with_entities(vec![Entity::new(
        EntityKind::Line {
            start: p(0.0, 0.0, 0.0),
            end: p(1.0, 1.0, 0.0),
        },
    )]);
    doc.models = vec![model, sheet_a, sheet_b];
    doc
}

fn model_entities() -> Vec<Entity> {
    let (n, tf) = tilted();
    let world = |x: f64, y: f64, z: f64| tf(p(x, y, z));
    let mut v: Vec<Entity> = Vec::new();
    v.push(Entity::new(EntityKind::Point {
        position: p(1.0, 2.0, 3.0),
    }));
    let mut line = on_layer(
        Entity::new(EntityKind::Line {
            start: p(0.0, 0.0, 0.0),
            end: p(100.5, 25.25, -3.0),
        }),
        "Walls",
    );
    line.color = Color::Rgb {
        r: 255,
        g: 128,
        b: 0,
    };
    line.linetype = Some("DASHED".into());
    line.lineweight = Lineweight::Millimeters(0.35);
    v.push(line);
    v.push(Entity::new(EntityKind::Circle {
        center: world(1.0, 2.0, 3.0),
        radius: 4.5,
        normal: Vec3::new(n.x / 3f64.sqrt(), n.y / 3f64.sqrt(), n.z / 3f64.sqrt()),
    }));
    v.push(Entity::new(EntityKind::Arc {
        center: p(-1.0, 2.0, -3.0),
        radius: 2.0,
        start_angle: 0.5,
        end_angle: 2.5,
        normal: Vec3::new(0.0, 0.0, -1.0),
    }));
    v.push(Entity::new(EntityKind::Ellipse {
        center: p(5.0, 5.0, 1.0),
        major_axis: Vec3::new(4.0, 3.0, 0.0),
        ratio: 0.4,
        start_param: 0.3,
        end_param: 4.0,
        normal: Vec3::Z,
    }));
    v.push(Entity::new(EntityKind::Polyline {
        vertices: vec![
            vtx(0.0, 0.0, 5.0, 0.5, 0.0, 0.2),
            vtx(10.0, 0.0, 5.0, 0.0, 0.2, 0.2),
            vtx(10.0, 10.0, 5.0, -0.25, 0.0, 0.0),
        ],
        closed: true,
        normal: Vec3::Z,
    }));
    let tilted_pl = Entity::new(EntityKind::Polyline {
        vertices: vec![
            vtx(0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
            vtx(0.0, 0.0, 0.0, 0.3, 0.0, 0.0),
            vtx(0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
        ]
        .into_iter()
        .zip([(1.0, 1.0, 2.0), (4.0, 1.0, 2.0), (4.0, 3.0, 2.0)])
        .map(|(mut vv, (x, y, z))| {
            vv.position = world(x, y, z);
            vv
        })
        .collect(),
        closed: false,
        normal: Vec3::new(n.x / 3f64.sqrt(), n.y / 3f64.sqrt(), n.z / 3f64.sqrt()),
    });
    v.push(tilted_pl);
    let mut pl3 = Entity::new(EntityKind::Polyline {
        vertices: vec![
            vtx(0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
            vtx(1.0, 1.0, 1.0, 0.0, 0.0, 0.0),
            vtx(2.0, 0.0, 5.0, 0.0, 0.0, 0.0),
        ],
        closed: false,
        normal: Vec3::Z,
    });
    pl3.props
        .insert("dxf.polyline_3d".into(), Value::Bool(true));
    v.push(pl3);
    v.push(Entity::new(EntityKind::Spline {
        degree: 3,
        knots: vec![0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 2.0, 2.0, 2.0],
        control_points: vec![
            p(0.0, 0.0, 0.0),
            p(1.0, 2.0, 0.0),
            p(2.0, 3.0, 1.0),
            p(3.0, 2.0, 0.0),
            p(4.0, 0.0, 0.0),
        ],
        weights: vec![1.0, 0.5, 2.0, 1.0, 1.0],
        fit_points: vec![],
        closed: false,
    }));
    v.push(Entity::new(EntityKind::Spline {
        degree: 3,
        knots: vec![],
        control_points: vec![],
        weights: vec![],
        fit_points: vec![
            p(0.0, 0.0, 0.0),
            p(1.0, 1.0, 0.0),
            p(2.0, 0.0, 0.0),
            p(3.0, 1.0, 0.0),
        ],
        closed: false,
    }));
    let text = |pos: Point3, halign, valign, value: &str, style: Option<&str>| {
        Entity::new(EntityKind::Text {
            position: pos,
            end_point: None,
            height: 2.5,
            rotation: 0.7,
            width_factor: 0.9,
            oblique: 0.1,
            value: value.into(),
            style: style.map(str::to_owned),
            halign,
            valign,
            normal: Vec3::Z,
        })
    };
    v.push(text(
        p(1.0, 1.0, 0.0),
        HAlign::Left,
        VAlign::Baseline,
        "Plain",
        None,
    ));
    v.push(text(
        p(2.0, 2.0, 0.0),
        HAlign::Center,
        VAlign::Middle,
        "\u{c7}al\u{131}\u{15f}ma \u{1F600} ^caret",
        Some("Narrow"),
    ));
    v.push(text(
        p(3.0, 3.0, 0.0),
        HAlign::Right,
        VAlign::Top,
        "Right/Top",
        Some("Standard"),
    ));
    let mut aligned = text(
        p(4.0, 4.0, 0.0),
        HAlign::Aligned,
        VAlign::Baseline,
        "Aligned",
        None,
    );
    if let EntityKind::Text { end_point, .. } = &mut aligned.kind {
        *end_point = Some(p(9.0, 4.0, 0.0));
    }
    v.push(aligned);
    let long = "x".repeat(300) + "\\P\u{15f}" + &"y".repeat(300);
    v.push(Entity::new(EntityKind::MText {
        position: p(0.0, 0.0, 0.0),
        height: 3.0,
        width: 40.0,
        rotation: 0.4,
        value: long.clone(),
        plain: long.replace("\\P", "\n"),
        style: Some("Narrow".into()),
        attachment: Attachment::BottomRight,
        line_spacing: 1.5,
        normal: Vec3::Z,
    }));
    let mut insert = Entity::new(EntityKind::Insert {
        block: "Door".into(),
        position: p(10.0, 20.0, 0.0),
        scale: Vec3::new(2.0, 3.0, 1.0),
        rotation: 0.5,
        normal: Vec3::Z,
        columns: 3,
        rows: 2,
        column_spacing: 15.0,
        row_spacing: 25.0,
    });
    insert.attributes = vec![
        Attribute::new("TAG", Value::Text("v\u{e9}".into())).with_position(p(10.0, 20.0, 0.0)),
        Attribute::new("HIDDEN", Value::Text("2".into()))
            .with_position(p(11.0, 21.0, 0.0))
            .with_invisible(true),
    ];
    v.push(insert);
    v.push(Entity::new(EntityKind::Hatch {
        loops: vec![
            HatchLoop {
                edges: vec![HatchEdge::Polyline {
                    vertices: vec![
                        vtx(0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
                        vtx(10.0, 0.0, 0.0, 0.5, 0.0, 0.0),
                        vtx(10.0, 10.0, 0.0, 0.0, 0.0, 0.0),
                        vtx(0.0, 10.0, 0.0, 0.0, 0.0, 0.0),
                    ],
                    closed: true,
                }],
                external: true,
            },
            HatchLoop {
                edges: vec![HatchEdge::Polyline {
                    vertices: vec![
                        vtx(2.0, 2.0, 0.0, 0.0, 0.0, 0.0),
                        vtx(4.0, 2.0, 0.0, 0.0, 0.0, 0.0),
                        vtx(4.0, 4.0, 0.0, 0.0, 0.0, 0.0),
                    ],
                    closed: true,
                }],
                external: false,
            },
        ],
        solid: true,
        pattern: Some("SOLID".into()),
        pattern_scale: 1.0,
        pattern_angle: 0.0,
        normal: Vec3::Z,
    }));
    v.push(Entity::new(EntityKind::Hatch {
        loops: vec![HatchLoop {
            edges: vec![
                HatchEdge::Line {
                    start: p(0.0, 0.0, 0.0),
                    end: p(10.0, 0.0, 0.0),
                },
                HatchEdge::Arc {
                    center: p(10.0, 5.0, 0.0),
                    radius: 5.0,
                    start_angle: -std::f64::consts::FRAC_PI_2,
                    end_angle: std::f64::consts::FRAC_PI_2,
                    ccw: true,
                },
                HatchEdge::Ellipse {
                    center: p(5.0, 10.0, 0.0),
                    major_axis: Vec3::new(5.0, 0.0, 0.0),
                    ratio: 0.5,
                    start_param: 0.0,
                    end_param: std::f64::consts::PI,
                    ccw: true,
                },
                HatchEdge::Spline {
                    degree: 2,
                    knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                    control_points: vec![p(0.0, 10.0, 0.0), p(-2.0, 5.0, 0.0), p(0.0, 0.0, 0.0)],
                    weights: vec![],
                },
            ],
            external: true,
        }],
        solid: false,
        pattern: Some("ANSI31".into()),
        pattern_scale: 1.5,
        pattern_angle: 0.25,
        normal: Vec3::Z,
    }));
    let dim = |ty, pts: Vec<Point3>, block: Option<&str>| {
        Entity::new(EntityKind::Dimension {
            dimension_type: ty,
            points: pts,
            text_position: Some(p(5.0, 5.0, 0.0)),
            measurement: Some(12.5),
            text: Some("<>".into()),
            block: block.map(str::to_owned),
            style: Some("ISO".into()),
        })
    };
    v.push(dim(
        DimensionType::Linear,
        vec![p(5.0, 6.0, 0.0), p(0.0, 0.0, 0.0), p(10.0, 0.0, 0.0)],
        Some("Door"),
    ));
    v.push(dim(
        DimensionType::Aligned,
        vec![p(5.0, 6.0, 0.0), p(0.0, 0.0, 0.0), p(10.0, 3.0, 0.0)],
        None,
    ));
    v.push(dim(
        DimensionType::Radius,
        vec![p(0.0, 0.0, 0.0), p(5.0, 0.0, 0.0)],
        None,
    ));
    v.push(dim(
        DimensionType::Diameter,
        vec![p(0.0, 0.0, 0.0), p(5.0, 0.0, 0.0)],
        None,
    ));
    v.push(dim(
        DimensionType::Angular,
        vec![
            p(0.0, 0.0, 0.0),
            p(1.0, 0.0, 0.0),
            p(2.0, 0.0, 0.0),
            p(0.0, 1.0, 0.0),
            p(0.0, 2.0, 0.0),
        ],
        None,
    ));
    v.push(dim(
        DimensionType::Angular3Point,
        vec![
            p(0.0, 0.0, 0.0),
            p(1.0, 0.0, 0.0),
            p(2.0, 0.0, 0.0),
            p(0.0, 1.0, 0.0),
        ],
        None,
    ));
    v.push(dim(
        DimensionType::Ordinate,
        vec![p(0.0, 0.0, 0.0), p(1.0, 2.0, 0.0), p(3.0, 4.0, 0.0)],
        None,
    ));
    v.push(Entity::new(EntityKind::Face {
        points: vec![
            p(0.0, 0.0, 1.0),
            p(1.0, 0.0, 1.0),
            p(1.0, 1.0, 1.0),
            p(0.0, 1.0, 1.0),
        ],
        filled: true,
    }));
    v.push(Entity::new(EntityKind::Face {
        points: vec![p(0.0, 0.0, 0.0), p(1.0, 0.0, 0.0), p(1.0, 1.0, 2.0)],
        filled: false,
    }));
    v.push(Entity::new(EntityKind::Face {
        points: vec![p(0.0, 0.0, 0.0), p(1.0, 0.0, 0.0), p(1.0, 1.0, 0.0)],
        filled: true,
    }));
    v.push(Entity::new(EntityKind::Leader {
        vertices: vec![p(0.0, 0.0, 0.0), p(2.0, 2.0, 0.0), p(5.0, 2.0, 0.0)],
        arrowhead: true,
    }));
    v.push(Entity::new(EntityKind::Image {
        path: Some("C:\\pics\\plan.png".into()),
        position: p(1.0, 2.0, 0.0),
        u_vector: Vec3::new(100.0, 0.0, 0.0),
        v_vector: Vec3::new(0.0, 50.0, 0.0),
        size_px: Some([200, 100]),
    }));
    v.push(Entity::new(EntityKind::Mesh {
        vertices: vec![
            p(0.0, 0.0, 0.0),
            p(1.0, 0.0, 0.0),
            p(1.0, 1.0, 0.0),
            p(0.0, 1.0, 0.5),
            p(2.0, 0.5, 1.0),
        ],
        faces: vec![vec![0, 1, 2, 3], vec![1, 4, 2]],
    }));
    let mut hidden = on_layer(
        Entity::new(EntityKind::Line {
            start: p(0.0, 0.0, 0.0),
            end: p(1.0, 0.0, 0.0),
        }),
        "Auto-created",
    );
    hidden.visible = false;
    hidden.linetype = Some("FANCY".into());
    v.push(hidden);
    v
}

/// What the writer must drop: unknown records, dangling INSERTs, VIEWPORTs in model space.
fn extras() -> Vec<Entity> {
    vec![
        Entity::new(EntityKind::Unknown {
            type_name: "dxf.WIPEOUT".into(),
        }),
        Entity::new(EntityKind::Unknown {
            type_name: "dgn.type_99".into(),
        }),
        Entity::new(EntityKind::Insert {
            block: "NoSuchBlock".into(),
            position: p(0.0, 0.0, 0.0),
            scale: Vec3::new(1.0, 1.0, 1.0),
            rotation: 0.0,
            normal: Vec3::Z,
            columns: 1,
            rows: 1,
            column_spacing: 0.0,
            row_spacing: 0.0,
        }),
        Entity::new(EntityKind::Viewport {
            center: p(0.0, 0.0, 0.0),
            width: 1.0,
            height: 1.0,
            view_center: p(0.0, 0.0, 0.0),
            view_height: 1.0,
        }),
        Entity::new(EntityKind::Polyline {
            vertices: vec![],
            closed: false,
            normal: Vec3::Z,
        }),
    ]
}

#[test]
fn every_kind_round_trips_in_every_version() {
    let out = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("dxf-out");
    std::fs::create_dir_all(&out).unwrap();
    for v in ALL {
        let doc = sample_doc();
        let mut with_extras = doc.clone();
        with_extras.models[0].entities.extend(extras());
        let (text, warnings) = cadkit_dxf::write_with_report(&with_extras, v).unwrap();
        std::fs::write(out.join(format!("synthetic_{}.dxf", v.acadver())), &text).unwrap();
        let ctx = v.acadver();
        assert!(
            warnings.iter().any(|w| w.message.contains("WIPEOUT")),
            "{ctx}: skipped unknown not reported"
        );
        assert!(
            warnings.iter().any(|w| w.message.contains("NoSuchBlock")),
            "{ctx}: dangling insert not reported"
        );
        assert!(text.contains(&format!("\r\n{}\r\n", v.acadver())));
        assert!(text.ends_with("  0\r\nEOF\r\n"));
        if v == DxfVersion::R12 {
            assert!(text.is_ascii(), "R12 output must be pure ASCII");
        }
        if matches!(v, DxfVersion::R12 | DxfVersion::R2000 | DxfVersion::R2004) {
            assert!(
                text.is_ascii(),
                "{ctx}: pre-2007 output must be pure ASCII (\\U+ escapes)"
            );
        }
        let back = read(text.as_bytes());
        assert_eq!(back.source.version, v.acadver());

        if v == DxfVersion::R12 {
            // Only the entities R12 has natively are compared one by one.
            let kinds = histogram(&back.models[0].entities);
            for (k, n) in [
                ("Point", 1),
                ("Insert", 1),
                ("Dimension", 7),
                ("Face", 3),
                ("Circle", 1),
                ("Arc", 1),
            ] {
                assert!(
                    kinds.get(k).copied().unwrap_or(0) >= n,
                    "{ctx}: {k} missing: {kinds:?}"
                );
            }
            continue;
        }

        assert_eq!(back.units, doc.units, "{ctx}");
        let names: Vec<&str> = back.layers.iter().map(|l| l.name.as_str()).collect();
        for want in [
            "0",
            "Walls",
            "Frozen",
            "\u{c7}al\u{131}\u{15f}ma",
            "Auto-created",
        ] {
            assert!(
                names.contains(&want),
                "{ctx}: layer {want} missing in {names:?}"
            );
        }
        let frozen = back.layers.iter().find(|l| l.name == "Frozen").unwrap();
        assert!(
            frozen.frozen && frozen.locked && !frozen.visible && !frozen.plottable,
            "{ctx}"
        );
        let walls = back.layers.iter().find(|l| l.name == "Walls").unwrap();
        assert_eq!(
            (walls.lineweight, walls.linetype.as_deref()),
            (Lineweight::Millimeters(0.5), Some("DASHED")),
            "{ctx}"
        );
        if v != DxfVersion::R2000 {
            assert_eq!(
                frozen.color,
                Color::Rgb {
                    r: 10,
                    g: 200,
                    b: 30
                },
                "{ctx}"
            );
        }
        assert!(
            back.linetypes
                .iter()
                .any(|l| l.name == "DASHED" && l.pattern == vec![12.5, -6.25]),
            "{ctx}"
        );
        assert!(
            back.linetypes.iter().any(|l| l.name == "FANCY"),
            "{ctx}: placeholder linetype"
        );
        let narrow = back
            .text_styles
            .iter()
            .find(|s| s.name == "Narrow")
            .unwrap();
        assert!(
            near(narrow.width_factor, 0.8)
                && near(narrow.oblique, 0.2)
                && narrow.font.as_deref() == Some("romans.shx"),
            "{ctx}"
        );

        assert_eq!(back.models.len(), 3, "{ctx}");
        let names: Vec<&str> = back.models.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["Model", "Sheet A", "Sheet B"], "{ctx}");
        for i in 0..3 {
            compare_lists(
                &format!("{ctx} model {i}"),
                &doc.models[i].entities,
                &back.models[i].entities,
                v,
            );
        }
        // Blocks: Door (with its ATTDEF) and the anonymous block.
        assert_eq!(back.blocks.len(), 2, "{ctx}");
        compare_lists(
            &format!("{ctx} block Door"),
            &doc.blocks[0].entities,
            &back.blocks[0].entities,
            v,
        );
        let attdef = back.blocks[0].entities.iter().find(
            |e| matches!(&e.kind, EntityKind::Unknown { type_name } if type_name == "dxf.ATTDEF"),
        );
        assert!(
            attdef
                .is_some_and(|e| e.props.get("dxf.attdef.tag") == Some(&Value::Text("TAG".into()))),
            "{ctx}: ATTDEF"
        );
        assert_eq!(back.blocks[1].name, "*U1");
        assert!(near(back.blocks[0].base_point.x, 1.0) && near(back.blocks[0].base_point.y, 2.0));
        // Image path survives through IMAGEDEF.
        assert!(
            back.models[0].entities.iter().any(|e| matches!(&e.kind, EntityKind::Image { path: Some(p), .. } if p == "C:\\pics\\plan.png")),
            "{ctx}: image path"
        );
        println!(
            "{ctx}: ok, {} bytes, {} writer warnings",
            text.len(),
            warnings.len()
        );
    }
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

#[test]
fn groups_are_flattened_with_their_name_in_xdata() {
    let mut doc = Document::default();
    let child1 = Entity::new(EntityKind::Line {
        start: p(0.0, 0.0, 0.0),
        end: p(1.0, 0.0, 0.0),
    });
    let child2 = Entity::new(EntityKind::Circle {
        center: p(0.0, 0.0, 0.0),
        radius: 1.0,
        normal: Vec3::Z,
    });
    let nested = Entity::new(EntityKind::Group {
        group_kind: GroupKind::Cell,
        name: Some("Inner".into()),
        origin: None,
        children: vec![child2.clone()],
    });
    let group = Entity::new(EntityKind::Group {
        group_kind: GroupKind::Cell,
        name: Some("Outer".into()),
        origin: Some(p(0.0, 0.0, 0.0)),
        children: vec![child1.clone(), nested],
    });
    doc.models
        .push(Model::new("Model", ModelKind::Model).with_entities(vec![group]));
    for v in ALL {
        let text = cadkit_dxf::write(&doc, v).unwrap();
        let back = read(text.as_bytes());
        let list = &back.models[0].entities;
        assert_eq!(list.len(), 2, "{v:?}");
        assert!(
            matches!(list[0].kind, EntityKind::Line { .. })
                && matches!(list[1].kind, EntityKind::Circle { .. })
        );
        let name = |e: &Entity| match e.props.get("dxf.xdata.CADKIT_GROUP") {
            Some(Value::List(items)) => match items.first() {
                Some(Value::List(pair)) => pair.get(1).cloned(),
                _ => None,
            },
            _ => None,
        };
        assert_eq!(name(&list[0]), Some(Value::Text("Outer".into())), "{v:?}");
        assert_eq!(name(&list[1]), Some(Value::Text("Inner".into())), "{v:?}");
    }
}

fn complex(kind: GroupKind, children: Vec<Entity>) -> Entity {
    Entity::new(EntityKind::Group {
        group_kind: kind,
        name: None,
        origin: None,
        children,
    })
}

fn line(a: Point3, b: Point3) -> Entity {
    Entity::new(EntityKind::Line { start: a, end: b })
}

fn arc(center: Point3, start: f64, end: f64, normal: Vec3) -> Entity {
    Entity::new(EntityKind::Arc {
        center,
        radius: 1.0,
        start_angle: start,
        end_angle: end,
        normal,
    })
}

fn written(group: Entity, v: DxfVersion) -> Vec<Entity> {
    let mut doc = Document::default();
    doc.models
        .push(Model::new("Model", ModelKind::Model).with_entities(vec![group]));
    let text = cadkit_dxf::write(&doc, v).unwrap();
    read(text.as_bytes()).models.remove(0).entities
}

fn one_polyline(list: &[Entity]) -> (Vec<(f64, f64, f64)>, bool) {
    assert_eq!(list.len(), 1, "{list:?}");
    let EntityKind::Polyline {
        vertices, closed, ..
    } = &list[0].kind
    else {
        panic!("not a polyline: {:?}", list[0].kind);
    };
    let pts = vertices
        .iter()
        .map(|v| (v.position.x, v.position.y, v.bulge))
        .collect();
    (pts, *closed)
}

fn assert_path(got: &[(f64, f64, f64)], want: &[(f64, f64, f64)]) {
    assert_eq!(got.len(), want.len(), "{got:?}");
    for (g, w) in got.iter().zip(want) {
        assert!(
            (g.0 - w.0).abs() < 1e-9 && (g.1 - w.1).abs() < 1e-9 && (g.2 - w.2).abs() < 1e-9,
            "{got:?} != {want:?}"
        );
    }
}

#[test]
fn complex_chain_is_one_bulged_polyline_with_the_header_symbology() {
    use std::f64::consts::{FRAC_PI_2, PI};
    let mut bent = Vertex::at(p(2.0, 3.0, 0.0));
    bent.bulge = 0.5;
    let mut chain = complex(
        GroupKind::ComplexChain,
        vec![
            line(p(0.0, 0.0, 0.0), p(1.0, 0.0, 0.0)),
            arc(p(1.0, 1.0, 0.0), -FRAC_PI_2, 0.0, Vec3::Z),
            Entity::new(EntityKind::Polyline {
                vertices: vec![
                    Vertex::at(p(2.0, 1.0, 0.0)),
                    bent,
                    Vertex::at(p(4.0, 3.0, 0.0)),
                ],
                closed: false,
                normal: Vec3::Z,
            }),
        ],
    );
    chain.layer = Some("Header".into());
    chain.color = Color::aci(3);
    if let EntityKind::Group { children, .. } = &mut chain.kind {
        for c in children {
            c.layer = Some("Child".into());
            c.color = Color::aci(1);
        }
    }
    let b = (PI / 8.0).tan();
    for v in ALL {
        let list = written(chain.clone(), v);
        let (pts, closed) = one_polyline(&list);
        assert!(!closed, "{v:?}");
        assert_path(
            &pts,
            &[
                (0.0, 0.0, 0.0),
                (1.0, 0.0, b),
                (2.0, 1.0, 0.0),
                (2.0, 3.0, 0.5),
                (4.0, 3.0, 0.0),
            ],
        );
        assert_eq!(list[0].layer.as_deref(), Some("Header"), "{v:?}");
        assert_eq!(list[0].color, Color::aci(3), "{v:?}");
    }
}

#[test]
fn complex_shape_with_a_reversed_arc_is_closed_with_a_clockwise_bulge() {
    use std::f64::consts::{FRAC_PI_2, PI};
    let reversed_about_up = arc(p(2.0, 1.0, 0.0), -FRAC_PI_2, FRAC_PI_2, Vec3::Z);
    let forward_about_down = arc(
        p(2.0, 1.0, 0.0),
        FRAC_PI_2,
        3.0 * FRAC_PI_2,
        Vec3::new(0.0, 0.0, -1.0),
    );
    for stored in [reversed_about_up, forward_about_down] {
        let shape = complex(
            GroupKind::ComplexShape,
            vec![
                line(p(0.0, 0.0, 0.0), p(0.0, 2.0, 0.0)),
                line(p(0.0, 2.0, 0.0), p(2.0, 2.0, 0.0)),
                stored,
                line(p(2.0, 0.0, 0.0), p(0.0, 0.0, 0.0)),
            ],
        );
        let (pts, closed) = one_polyline(&written(shape, DxfVersion::R2013));
        assert!(closed);
        let b = -(PI / 4.0).tan();
        assert_path(
            &pts,
            &[
                (0.0, 0.0, 0.0),
                (0.0, 2.0, 0.0),
                (2.0, 2.0, b),
                (2.0, 0.0, 0.0),
            ],
        );
    }
}

#[test]
fn nested_complex_chain_is_merged() {
    use std::f64::consts::{FRAC_PI_2, PI};
    let inner = complex(
        GroupKind::ComplexChain,
        vec![
            line(p(2.0, 0.0, 0.0), p(1.0, 0.0, 0.0)),
            arc(p(2.0, 1.0, 0.0), -FRAC_PI_2, 0.0, Vec3::Z),
        ],
    );
    let chain = complex(
        GroupKind::ComplexChain,
        vec![line(p(0.0, 0.0, 0.0), p(1.0, 0.0, 0.0)), inner],
    );
    let (pts, closed) = one_polyline(&written(chain, DxfVersion::R2013));
    assert!(!closed);
    let b = (PI / 8.0).tan();
    assert_path(
        &pts,
        &[
            (0.0, 0.0, 0.0),
            (1.0, 0.0, 0.0),
            (2.0, 0.0, b),
            (3.0, 1.0, 0.0),
        ],
    );
}

#[test]
fn complex_shape_keeps_a_segment_shorter_than_the_joint_tolerance() {
    let shape = complex(
        GroupKind::ComplexShape,
        vec![
            line(p(0.0, 0.0, 0.0), p(3.0, 0.0, 0.0)),
            line(p(3.0, 0.0004, 0.0), p(3.0, 0.0, 0.0)),
            line(p(3.0, 0.0004, 0.0), p(3.0, 3.0, 0.0)),
            line(p(3.0, 3.0, 0.0), p(0.0, 3.0, 0.0)),
            line(p(0.0, 3.0, 0.0), p(0.0, 0.0, 0.0)),
        ],
    );
    let (pts, closed) = one_polyline(&written(shape, DxfVersion::R2013));
    assert!(closed);
    assert_path(
        &pts,
        &[
            (0.0, 0.0, 0.0),
            (3.0, 0.0, 0.0),
            (3.0, 0.0004, 0.0),
            (3.0, 3.0, 0.0),
            (0.0, 3.0, 0.0),
        ],
    );
}

#[test]
fn bulged_complex_chain_off_its_plane_keeps_its_children() {
    use std::f64::consts::FRAC_PI_2;
    let chain = complex(
        GroupKind::ComplexChain,
        vec![
            line(p(0.0, 0.0, 0.001), p(1.0, 0.0, 0.0)),
            arc(p(1.0, 1.0, 0.0), -FRAC_PI_2, 0.0, Vec3::Z),
        ],
    );
    let list = written(chain, DxfVersion::R2013);
    assert_eq!(list.len(), 2, "{list:?}");
    assert!(matches!(list[1].kind, EntityKind::Arc { .. }));
}

#[test]
fn circular_ellipse_and_long_arc_children_become_bulges() {
    use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};
    let ellipse = complex(
        GroupKind::ComplexChain,
        vec![
            line(p(0.0, 0.0, 0.0), p(1.0, 0.0, 0.0)),
            Entity::new(EntityKind::Ellipse {
                center: p(1.0, 1.0, 0.0),
                major_axis: Vec3::new(0.0, -1.0, 0.0),
                ratio: 1.0,
                start_param: 0.0,
                end_param: FRAC_PI_2,
                normal: Vec3::Z,
            }),
        ],
    );
    let (pts, _) = one_polyline(&written(ellipse, DxfVersion::R2013));
    let b = (PI / 8.0).tan();
    assert_path(&pts, &[(0.0, 0.0, 0.0), (1.0, 0.0, b), (2.0, 1.0, 0.0)]);

    let long = complex(
        GroupKind::ComplexChain,
        vec![
            line(p(0.0, 0.0, 0.0), p(1.0, 0.0, 0.0)),
            arc(p(1.0, 1.0, 0.0), -FRAC_PI_2, PI, Vec3::Z),
        ],
    );
    let (pts, _) = one_polyline(&written(long, DxfVersion::R2013));
    let b = (3.0 * PI / 16.0).tan();
    let mid = 1.0 + FRAC_PI_4.cos();
    assert_path(
        &pts,
        &[
            (0.0, 0.0, 0.0),
            (1.0, 0.0, b),
            (mid, mid, b),
            (0.0, 1.0, 0.0),
        ],
    );
}

#[test]
fn long_chain_preserves_a_half_metre_gap() {
    let at = |x| p(x, 0.0, 0.0);
    let segments = vec![line(at(0.0), at(500.0)), line(at(500.5), at(1000.0))];
    let output = written(
        complex(GroupKind::ComplexChain, segments.clone()),
        DxfVersion::R2018,
    );
    assert_eq!(output.len(), segments.len());
    for (got, original) in output.iter().zip(segments) {
        assert_eq!(got.kind, original.kind);
    }
}

#[test]
fn complex_chain_with_a_gap_or_a_spline_keeps_its_children() {
    let gap = complex(
        GroupKind::ComplexChain,
        vec![
            line(p(0.0, 0.0, 0.0), p(1.0, 0.0, 0.0)),
            line(p(1.5, 0.0, 0.0), p(2.0, 0.0, 0.0)),
        ],
    );
    let spline = complex(
        GroupKind::ComplexChain,
        vec![
            line(p(0.0, 0.0, 0.0), p(1.0, 0.0, 0.0)),
            Entity::new(EntityKind::Spline {
                degree: 2,
                knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                control_points: vec![p(1.0, 0.0, 0.0), p(2.0, 1.0, 0.0), p(3.0, 0.0, 0.0)],
                weights: vec![],
                fit_points: vec![],
                closed: false,
            }),
        ],
    );
    for (group, second) in [(gap, "Line"), (spline, "Spline")] {
        let list = written(group, DxfVersion::R2013);
        assert_eq!(list.len(), 2, "{list:?}");
        assert!(matches!(list[0].kind, EntityKind::Line { .. }));
        assert_eq!(type_name(&list[1]), second);
    }
}

#[test]
fn ellipse_with_ratio_above_one_is_normalised() {
    let mut doc = Document::default();
    doc.models.push(
        Model::new("Model", ModelKind::Model).with_entities(vec![Entity::new(
            EntityKind::Ellipse {
                center: p(1.0, 2.0, 0.0),
                major_axis: Vec3::new(2.0, 0.0, 0.0),
                ratio: 2.0,
                start_param: 0.5,
                end_param: 2.0,
                normal: Vec3::Z,
            },
        )]),
    );
    let text = cadkit_dxf::write(&doc, DxfVersion::R2013).unwrap();
    let back = read(text.as_bytes());
    let EntityKind::Ellipse {
        center,
        major_axis,
        ratio,
        start_param,
        end_param,
        ..
    } = back.models[0].entities[0].kind
    else {
        panic!()
    };
    assert!(ratio <= 1.0);
    // Same curve: compare the point at the original parameter 1.0.
    let orig = |t: f64| (1.0 + 2.0 * t.cos(), 2.0 + 4.0 * t.sin());
    let minor = (-major_axis.y * ratio, major_axis.x * ratio);
    let t_new = 1.0 - std::f64::consts::FRAC_PI_2;
    let got = (
        center.x + major_axis.x * t_new.cos() + minor.0 * t_new.sin(),
        center.y + major_axis.y * t_new.cos() + minor.1 * t_new.sin(),
    );
    let want = orig(1.0);
    assert!(
        (got.0 - want.0).abs() < 1e-9 && (got.1 - want.1).abs() < 1e-9,
        "{got:?} vs {want:?}"
    );
    assert!(end_param > start_param);
}

#[test]
fn fit_point_splines_carry_dgn_curve_end_tangents() {
    let spline = |props: &[(&str, Value)]| {
        let mut e = Entity::new(EntityKind::Spline {
            degree: 3,
            knots: Vec::new(),
            control_points: Vec::new(),
            weights: Vec::new(),
            fit_points: vec![p(0.0, 0.0, 0.0), p(1.0, 1.0, 0.0), p(2.0, 0.0, 0.0)],
            closed: false,
        });
        for (k, v) in props {
            e.props.insert((*k).into(), v.clone());
        }
        e
    };
    let list = |v: [f64; 3]| Value::List(v.iter().map(|f| Value::Float(*f)).collect());
    let groups = |e: Entity| {
        let mut doc = Document::default();
        doc.models
            .push(Model::new("Model", ModelKind::Model).with_entities(vec![e]));
        let text = cadkit_dxf::write(&doc, DxfVersion::R2013).unwrap();
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        let start = lines.windows(2).position(|w| w == ["0", "SPLINE"]).unwrap();
        let mut out = Vec::new();
        for pair in lines[start + 2..].chunks(2) {
            if pair[0] == "0" {
                break;
            }
            out.push((pair[0].parse::<i32>().unwrap(), pair[1].to_owned()));
        }
        out
    };
    let value = |g: &[(i32, String)], code: i32| {
        g.iter()
            .find(|(c, _)| *c == code)
            .map(|(_, v)| v.parse::<f64>().unwrap())
    };
    // Tangents are written normalised in groups 12 / 13.
    let g = groups(spline(&[
        ("dgn.curve_start_tangent", list([0.6, 0.0, 0.0])),
        ("dgn.curve_end_tangent", list([0.0, -0.5, 0.0])),
    ]));
    assert_eq!(value(&g, 12), Some(1.0));
    assert_eq!(value(&g, 22), Some(0.0));
    assert_eq!(value(&g, 13), Some(0.0));
    assert_eq!(value(&g, 23), Some(-1.0));
    // Absent, zero or malformed tangents leave the fit data with free ends.
    for props in [
        vec![],
        vec![("dgn.curve_start_tangent", list([0.0, 0.0, 0.0]))],
        vec![("dgn.curve_end_tangent", Value::Text("x".into()))],
    ] {
        let g = groups(spline(&props));
        assert!(g.iter().all(|(c, _)| *c != 12 && *c != 13), "{g:?}");
    }
}

#[test]
fn attribs_take_the_attribute_symbology_when_set() {
    let mut insert = Entity::insert("B", p(0.0, 0.0, 0.0))
        .with_color(Color::Aci { index: 1 })
        .with_lineweight(Lineweight::Millimeters(0.25));
    insert.attributes = vec![
        Attribute::new("OWN", Value::Text("a".into()))
            .with_color(Color::Aci { index: 5 })
            .with_lineweight(Lineweight::Millimeters(0.7)),
        Attribute::new("BYBLOCK", Value::Text("b".into()))
            .with_color(Color::ByBlock)
            .with_lineweight(Lineweight::ByBlock),
        Attribute::new("NONE", Value::Text("c".into())),
    ];
    let mut doc = Document::default();
    doc.blocks.push(Block::new("B"));
    doc.models
        .push(Model::new("Model", ModelKind::Model).with_entities(vec![insert]));
    let text = cadkit_dxf::write(&doc, DxfVersion::R2013).unwrap();
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    // (62 color, 370 lineweight) of every ATTRIB, absent groups as None.
    let mut attribs = Vec::new();
    for start in lines
        .windows(2)
        .enumerate()
        .filter(|(_, w)| *w == ["0", "ATTRIB"])
        .map(|(i, _)| i)
    {
        let mut groups = (None, None);
        for pair in lines[start + 2..].chunks(2) {
            match pair[0] {
                "0" => break,
                "62" => groups.0 = Some(pair[1].to_owned()),
                "370" => groups.1 = Some(pair[1].to_owned()),
                _ => {}
            }
        }
        attribs.push(groups);
    }
    let some = |s: &str| Some(s.to_owned());
    assert_eq!(
        attribs,
        vec![
            (some("5"), some("70")),
            (some("0"), some("-2")),
            (some("1"), some("25")),
        ]
    );
}

#[test]
fn names_are_cleaned_and_duplicates_dropped() {
    let mut doc = Document::default();
    doc.layers = vec![
        Layer::new("Bad:Name*?").with_color(Color::Aci { index: 2 }),
        Layer::new("bad:name*?").with_color(Color::Aci { index: 5 }),
    ];
    doc.models.push(
        Model::new("Model", ModelKind::Model).with_entities(vec![on_layer(
            Entity::new(EntityKind::Point {
                position: p(0.0, 0.0, 0.0),
            }),
            "Bad:Name*?",
        )]),
    );
    doc.models.push(Model::new("Model", ModelKind::Layout));
    doc.models.push(Model::new("Model", ModelKind::Layout));
    let back = read(
        cadkit_dxf::write(&doc, DxfVersion::R2018)
            .unwrap()
            .as_bytes(),
    );
    let layer_names: Vec<&str> = back.layers.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(
        layer_names
            .iter()
            .filter(|n| n.starts_with("Bad_Name"))
            .count(),
        1,
        "{layer_names:?}"
    );
    assert_eq!(
        back.models[0].entities[0].layer.as_deref(),
        Some("Bad_Name__")
    );
    let names: Vec<&str> = back.models.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["Model", "Model_2", "Model_3"]);
}

#[test]
fn empty_documents_and_all_unknown_do_not_panic() {
    for v in ALL {
        let text = cadkit_dxf::write(&Document::default(), v).unwrap();
        let back = read(text.as_bytes());
        assert!(back.models[0].entities.is_empty());
        let mut doc = Document::default();
        doc.models.push(Model::default().with_entities(extras()));
        assert!(cadkit_dxf::write(&doc, v).is_ok());
    }
}

#[test]
fn numbers_keep_full_precision() {
    let mut doc = Document::default();
    let x = 123_456.789_012_345_67_f64;
    let tiny = 1.234_567_890_123_456e-9_f64;
    doc.models.push(
        Model::new("Model", ModelKind::Model).with_entities(vec![Entity::new(EntityKind::Line {
            start: p(x, tiny, -0.1),
            end: p(1e300, -1e-300, std::f64::consts::PI),
        })]),
    );
    for v in ALL {
        let back = read(cadkit_dxf::write(&doc, v).unwrap().as_bytes());
        let EntityKind::Line { start, end } = back.models[0].entities[0].kind else {
            panic!()
        };
        assert_eq!((start.x, start.y, start.z), (x, tiny, -0.1), "{v:?}");
        assert_eq!(
            (end.x, end.y, end.z),
            (1e300, -1e-300, std::f64::consts::PI),
            "{v:?}"
        );
    }
}

#[test]
fn polygon_interiors_are_hatch_boundaries_or_r12_outlines() {
    let ring = |a, b| {
        vec![
            p(a, a, 3.),
            p(b, a, 3.),
            p(b, b, 3.),
            p(a, b, 3.),
            p(a, a, 3.),
        ]
    };
    let mut doc = Document::default();
    doc.models.push(
        Model::default()
            .with_is_3d(true)
            .with_entities(vec![Entity::new(EntityKind::Polygon {
                exterior: ring(0., 10.),
                interiors: vec![ring(2., 3.)],
            })]),
    );
    for version in [DxfVersion::R12, DxfVersion::R2018] {
        let output = cadkit_dxf::write(&doc, version).unwrap();
        let read = cadkit_dxf::read(output.as_bytes(), &ReadOptions::default()).unwrap();
        if version == DxfVersion::R12 {
            assert_eq!(read.models[0].entities.len(), 2);
        } else if let EntityKind::Hatch { loops, .. } = &read.models[0].entities[0].kind {
            assert_eq!(loops.len(), 2);
            assert!(loops[0].external);
            assert!(!loops[1].external);
        } else {
            panic!("expected HATCH");
        }
    }
}

fn dgn(mut e: Entity, dgn_type: i64, fill: Option<i64>) -> Entity {
    e.props.insert("dgn.type".into(), Value::Int(dgn_type));
    if let Some(rgb) = fill {
        e.props.insert("dgn.fill_rgb".into(), Value::Int(rgb));
    }
    e.color = Color::aci(3);
    e
}

fn square(a: f64, b: f64) -> Entity {
    Entity::new(EntityKind::Polyline {
        vertices: [(a, a), (b, a), (b, b), (a, b)]
            .into_iter()
            .map(|(x, y)| Vertex::at(p(x, y, 0.0)))
            .collect(),
        closed: true,
        normal: Vec3::Z,
    })
}

fn hatch_loops(e: &Entity) -> &[HatchLoop] {
    match &e.kind {
        EntityKind::Hatch { loops, solid, .. } => {
            assert!(*solid);
            loops
        }
        k => panic!("expected HATCH, got {k:?}"),
    }
}

const FILL: Color = Color::Rgb {
    r: 0x12,
    g: 0x34,
    b: 0x56,
};

#[test]
fn filled_dgn_shape_gets_a_true_colour_hatch_before_its_outline() {
    let shape = dgn(square(0.0, 2.0), 6, Some(0x12_3456));
    let list = written(shape.clone(), DxfVersion::R2018);
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(hatch_loops(&list[0]).len(), 1);
    assert_eq!(list[0].color, FILL);
    assert!(matches!(list[1].kind, EntityKind::Polyline { .. }));
    assert_eq!(list[1].color, Color::aci(3));
    assert_eq!(written(shape, DxfVersion::R12).len(), 1);
    assert_eq!(
        written(dgn(square(0.0, 2.0), 6, None), DxfVersion::R2018).len(),
        1
    );
    let filled_line = dgn(line(p(0.0, 0.0, 0.0), p(1.0, 0.0, 0.0)), 3, Some(0x12_3456));
    assert_eq!(written(filled_line, DxfVersion::R2018).len(), 1);
}

#[test]
fn filled_dgn_ellipse_hatch_has_an_ellipse_edge_also_inside_a_cell() {
    let ellipse = dgn(
        Entity::new(EntityKind::Ellipse {
            center: p(1.0, 1.0, 0.0),
            major_axis: Vec3::new(2.0, 0.0, 0.0),
            ratio: 0.5,
            start_param: 0.0,
            end_param: std::f64::consts::TAU,
            normal: Vec3::Z,
        }),
        15,
        Some(0x12_3456),
    );
    let cell = complex(GroupKind::Cell, vec![ellipse.clone()]);
    for e in [ellipse, cell] {
        let list = written(e, DxfVersion::R2018);
        assert_eq!(list.len(), 2, "{list:?}");
        let loops = hatch_loops(&list[0]);
        assert!(matches!(
            loops[0].edges.as_slice(),
            [HatchEdge::Ellipse { ratio, .. }] if near(*ratio, 0.5)
        ));
        assert_eq!(list[0].color, FILL);
        assert!(matches!(list[1].kind, EntityKind::Ellipse { .. }));
    }
}

#[test]
fn filled_dgn_complex_shape_hatch_is_its_bulged_loop() {
    use std::f64::consts::PI;
    let shape = dgn(
        complex(
            GroupKind::ComplexShape,
            vec![
                line(p(-1.0, 0.0, 0.0), p(1.0, 0.0, 0.0)),
                arc(p(0.0, 0.0, 0.0), 0.0, PI, Vec3::Z),
            ],
        ),
        14,
        Some(0x12_3456),
    );
    let list = written(shape, DxfVersion::R2018);
    assert_eq!(list.len(), 2, "{list:?}");
    let loops = hatch_loops(&list[0]);
    let [HatchEdge::Polyline { vertices, closed }] = loops[0].edges.as_slice() else {
        panic!("{loops:?}");
    };
    assert!(*closed);
    assert!(vertices.iter().any(|v| v.bulge != 0.0), "{vertices:?}");
    assert!(matches!(
        list[1].kind,
        EntityKind::Polyline { closed: true, .. }
    ));
}

#[test]
fn cell_with_a_hole_is_one_hatch_with_an_inner_loop() {
    let mut hole = dgn(square(1.0, 2.0), 6, None);
    hole.props.insert("dgn.hole".into(), Value::Bool(true));
    let solid = dgn(square(0.0, 3.0), 6, Some(0x12_3456));
    let cell = complex(GroupKind::Cell, vec![solid.clone(), hole.clone()]);
    let list = written(cell, DxfVersion::R2018);
    assert_eq!(list.len(), 3, "{list:?}");
    let loops = hatch_loops(&list[0]);
    assert_eq!(loops.len(), 2);
    assert!(loops[0].external && !loops[1].external);
    assert_eq!(list[0].color, FILL);
    let bare = complex(
        GroupKind::Cell,
        vec![dgn(square(0.0, 3.0), 6, None), hole.clone()],
    );
    assert_eq!(written(bare, DxfVersion::R2018).len(), 2);
    let mut filled_hole = hole;
    filled_hole
        .props
        .insert("dgn.fill_rgb".into(), Value::Int(0x12_3456));
    let only_holes = complex(GroupKind::Cell, vec![filled_hole]);
    let list = written(only_holes, DxfVersion::R2018);
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(hatch_loops(&list[0]).len(), 1);
}

#[test]
fn hole_ellipse_in_a_cell_is_an_inner_ellipse_loop() {
    let mut hole = dgn(
        Entity::new(EntityKind::Ellipse {
            center: p(1.5, 1.5, 0.0),
            major_axis: Vec3::new(1.0, 0.0, 0.0),
            ratio: 0.5,
            start_param: 0.0,
            end_param: std::f64::consts::TAU,
            normal: Vec3::Z,
        }),
        15,
        None,
    );
    hole.props.insert("dgn.hole".into(), Value::Bool(true));
    let solid = dgn(square(0.0, 3.0), 6, Some(0x12_3456));
    let list = written(
        complex(GroupKind::Cell, vec![solid, hole]),
        DxfVersion::R2018,
    );
    assert_eq!(list.len(), 3, "{list:?}");
    let loops = hatch_loops(&list[0]);
    assert_eq!(loops.len(), 2);
    assert!(!loops[1].external);
    assert!(matches!(
        loops[1].edges.as_slice(),
        [HatchEdge::Ellipse { .. }]
    ));
}

#[test]
fn hole_cell_after_a_clockwise_shape_has_up_normal_and_true_bulges() {
    use std::f64::consts::PI;
    let mut cw = square(0.0, 3.0);
    if let EntityKind::Polyline { vertices, .. } = &mut cw.kind {
        vertices.reverse();
    }
    let solid = dgn(cw, 6, Some(0x12_3456));
    let mut hole = dgn(
        complex(
            GroupKind::ComplexShape,
            vec![
                line(p(0.5, 1.5, 0.0), p(2.5, 1.5, 0.0)),
                arc(p(1.5, 1.5, 0.0), 0.0, PI, Vec3::Z),
            ],
        ),
        14,
        None,
    );
    hole.props.insert("dgn.hole".into(), Value::Bool(true));
    let list = written(
        complex(GroupKind::Cell, vec![solid, hole]),
        DxfVersion::R2018,
    );
    let EntityKind::Hatch { normal, loops, .. } = &list[0].kind else {
        panic!("{list:?}");
    };
    assert!(near(normal.z, 1.0), "{normal:?}");
    let [HatchEdge::Polyline { vertices, .. }] = loops[1].edges.as_slice() else {
        panic!("{loops:?}");
    };
    let n = vertices.len();
    let (i, v) = vertices
        .iter()
        .enumerate()
        .find(|(_, v)| v.bulge != 0.0)
        .expect("bulged segment");
    let dx = vertices[(i + 1) % n].position.x - v.position.x;
    // The arc runs above its chord (y > 1.5): clockwise when going +x.
    assert!(v.bulge * dx < 0.0, "{vertices:?}");
}

#[test]
fn vertical_filled_complex_shape_hatch_lies_in_its_plane() {
    let shape = dgn(
        complex(
            GroupKind::ComplexShape,
            vec![
                line(p(0.0, 0.0, 0.0), p(2.0, 0.0, 0.0)),
                line(p(2.0, 0.0, 0.0), p(2.0, 0.0, 2.0)),
                line(p(2.0, 0.0, 2.0), p(0.0, 0.0, 0.0)),
            ],
        ),
        14,
        Some(0x12_3456),
    );
    let list = written(shape, DxfVersion::R2018);
    let EntityKind::Hatch { normal, .. } = &list[0].kind else {
        panic!("{list:?}");
    };
    assert!(near(normal.y.abs(), 1.0), "{normal:?}");
}

#[test]
fn filled_complex_shape_with_gaps_is_filled_with_its_points_joined() {
    let shape = dgn(
        complex(
            GroupKind::ComplexShape,
            vec![
                line(p(0.0, 0.0, 0.0), p(2.0, 0.0, 0.0)),
                line(p(2.0, 1.0, 0.0), p(2.0, 2.0, 0.0)),
                line(p(2.0, 2.0, 0.0), p(0.0, 0.0, 0.0)),
            ],
        ),
        14,
        Some(0x12_3456),
    );
    let list = written(shape, DxfVersion::R2018);
    let [HatchEdge::Polyline { vertices, .. }] = hatch_loops(&list[0])[0].edges.as_slice() else {
        panic!("{list:?}");
    };
    let got: Vec<_> = vertices
        .iter()
        .map(|v| (v.position.x, v.position.y))
        .collect();
    assert_eq!(got, [(0.0, 0.0), (2.0, 0.0), (2.0, 1.0), (2.0, 2.0)]);
}

#[test]
fn by_level_and_by_cell_fills_are_bylayer_and_byblock_hatches() {
    for (index, color) in [
        (0xffff_ffff_i64, Color::ByLayer),
        (0xffff_fffe, Color::ByBlock),
    ] {
        let mut shape = dgn(square(0.0, 2.0), 6, None);
        shape
            .props
            .insert("dgn.fill_color".into(), Value::Int(index));
        let list = written(shape, DxfVersion::R2018);
        assert_eq!(list.len(), 2, "{list:?}");
        hatch_loops(&list[0]);
        assert_eq!(list[0].color, color);
    }
    let mut extended = dgn(square(0.0, 2.0), 6, None);
    extended
        .props
        .insert("dgn.fill_color".into(), Value::Int(300));
    assert_eq!(written(extended, DxfVersion::R2018).len(), 1);
}

#[test]
fn holes_at_a_block_top_level_cut_its_filled_solids() {
    let mut hole = dgn(square(1.0, 2.0), 6, Some(0x12_3456));
    hole.props.insert("dgn.hole".into(), Value::Bool(true));
    let solid = dgn(square(0.0, 3.0), 6, Some(0x12_3456));
    let mut doc = Document::default();
    doc.blocks
        .push(Block::new("CELL").with_entities(vec![solid, hole]));
    let text = cadkit_dxf::write(&doc, DxfVersion::R2018).unwrap();
    let back = read(text.as_bytes());
    let block = back.blocks.iter().find(|b| b.name == "CELL").unwrap();
    let hatches: Vec<_> = block
        .entities
        .iter()
        .filter(|e| matches!(e.kind, EntityKind::Hatch { .. }))
        .collect();
    assert_eq!(hatches.len(), 1, "{:?}", block.entities);
    let loops = hatch_loops(hatches[0]);
    assert!(loops.len() == 2 && loops[0].external && !loops[1].external);
    assert_eq!(block.entities.len(), 3);
}

fn is_hatch(e: &Entity) -> bool {
    matches!(e.kind, EntityKind::Hatch { .. })
}

fn loop_vertices(l: &HatchLoop) -> Vec<(f64, f64, f64)> {
    let [HatchEdge::Polyline { vertices, .. }] = l.edges.as_slice() else {
        panic!("{l:?}")
    };
    vertices
        .iter()
        .map(|v| (v.position.x, v.position.y, v.bulge))
        .collect()
}

#[test]
fn cell_placing_shared_cells_with_holes_fills_once_after_the_rest() {
    let filled_hole = |a, b| {
        let mut h = dgn(square(a, b), 6, Some(0x12_3456));
        h.props.insert("dgn.hole".into(), Value::Bool(true));
        h
    };
    let mut doc = Document::default();
    doc.blocks.push(Block::new("SOLID").with_entities(vec![dgn(
        square(0.0, 9.0),
        6,
        Some(0x12_3456),
    )]));
    doc.blocks.push(
        Block::new("HOLES").with_entities(vec![filled_hole(1.0, 2.0), filled_hole(4.0, 5.0)]),
    );
    doc.blocks.push(Block::new("SYMBOL").with_entities(vec![dgn(
        square(0.0, 1.0),
        6,
        Some(0x65_4321),
    )]));
    let at = p(100.0, 0.0, 0.0);
    let cell = complex(
        GroupKind::Cell,
        vec![Entity::insert("SOLID", at), Entity::insert("HOLES", at)],
    );
    let plain = complex(GroupKind::Cell, vec![Entity::insert("SYMBOL", at)]);
    let after = line(p(0.0, 0.0, 0.0), p(1.0, 0.0, 0.0));
    doc.models
        .push(Model::new("Model", ModelKind::Model).with_entities(vec![cell, plain, after]));
    let back = read(
        cadkit_dxf::write(&doc, DxfVersion::R2018)
            .unwrap()
            .as_bytes(),
    );
    let last = back.models[0].entities.last().unwrap();
    let loops = hatch_loops(last);
    assert_eq!(loops.len(), 3, "{loops:?}");
    assert!(loops[0].external && !loops[1].external && !loops[2].external);
    assert_eq!(loop_vertices(&loops[1])[0], (101.0, 1.0, 0.0));
    assert_eq!(last.color, FILL);
    let hatches = |name: &str| {
        let b = back.blocks.iter().find(|b| b.name == name).unwrap();
        b.entities.iter().filter(|e| is_hatch(e)).count()
    };
    assert_eq!(
        (hatches("SOLID"), hatches("HOLES"), hatches("SYMBOL")),
        (0, 0, 1)
    );
}

fn hole_of(mut e: Entity) -> Entity {
    e.props.insert("dgn.hole".into(), Value::Bool(true));
    e
}

fn scaled_insert(block: &str, at: Point3, sx: f64) -> Entity {
    let mut e = Entity::insert(block, at);
    if let EntityKind::Insert { scale, .. } = &mut e.kind {
        scale.x = sx;
    }
    e
}

fn write_back(blocks: Vec<Block>, model: Vec<Entity>) -> Document {
    let mut doc = Document::default();
    doc.blocks = blocks;
    doc.models
        .push(Model::new("Model", ModelKind::Model).with_entities(model));
    read(
        cadkit_dxf::write(&doc, DxfVersion::R2018)
            .unwrap()
            .as_bytes(),
    )
}

fn hatches_in<'d>(doc: &'d Document, block: Option<&str>) -> Vec<&'d Entity> {
    let list = match block {
        Some(name) => &doc.blocks.iter().find(|b| b.name == name).unwrap().entities,
        None => &doc.models[0].entities,
    };
    list.iter().filter(|e| is_hatch(e)).collect()
}

#[test]
fn shared_cell_placed_in_the_model_keeps_its_hole_hatch() {
    let back = write_back(
        vec![
            Block::new("CELL").with_entities(vec![
                dgn(square(0.0, 3.0), 6, Some(0x12_3456)),
                hole_of(dgn(square(1.0, 2.0), 6, None)),
            ]),
            Block::new("SYM").with_entities(vec![dgn(square(0.0, 1.0), 6, Some(0x12_3456))]),
        ],
        vec![
            Entity::insert("CELL", p(0.0, 0.0, 0.0)),
            Entity::insert("SYM", p(9.0, 0.0, 0.0)),
        ],
    );
    let cell = hatches_in(&back, Some("CELL"));
    assert_eq!(cell.len(), 1);
    assert_eq!(hatch_loops(cell[0]).len(), 2);
    assert_eq!(hatches_in(&back, Some("SYM")).len(), 1);
    assert!(hatches_in(&back, None).is_empty());
}

#[test]
fn other_placements_of_a_merged_shared_cell_keep_their_fill() {
    let back = write_back(
        vec![
            Block::new("SOLID").with_entities(vec![dgn(square(0.0, 3.0), 6, Some(0x12_3456))]),
            Block::new("HOLES").with_entities(vec![hole_of(dgn(square(1.0, 2.0), 6, None))]),
        ],
        vec![
            complex(
                GroupKind::Cell,
                vec![
                    Entity::insert("SOLID", p(0.0, 0.0, 0.0)),
                    Entity::insert("HOLES", p(0.0, 0.0, 0.0)),
                ],
            ),
            complex(
                GroupKind::Cell,
                vec![Entity::insert("SOLID", p(100.0, 0.0, 0.0))],
            ),
            Entity::insert("SOLID", p(200.0, 0.0, 0.0)),
        ],
    );
    assert!(hatches_in(&back, Some("SOLID")).is_empty());
    let model = hatches_in(&back, None);
    let firsts: Vec<_> = model
        .iter()
        .map(|h| (hatch_loops(h).len(), loop_vertices(&hatch_loops(h)[0])[0]))
        .collect();
    assert_eq!(
        firsts,
        vec![
            (1, (100.0, 0.0, 0.0)),
            (1, (200.0, 0.0, 0.0)),
            (2, (0.0, 0.0, 0.0))
        ]
    );
}

#[test]
fn merged_shared_cell_does_not_take_the_shared_cells_it_places() {
    let back = write_back(
        vec![
            Block::new("B").with_entities(vec![
                dgn(square(0.0, 3.0), 6, Some(0x12_3456)),
                hole_of(dgn(square(1.0, 2.0), 6, None)),
            ]),
            Block::new("A").with_entities(vec![
                hole_of(dgn(square(5.0, 6.0), 6, None)),
                Entity::insert("B", p(0.0, 0.0, 0.0)),
            ]),
            Block::new("S").with_entities(vec![dgn(square(4.0, 7.0), 6, Some(0x12_3456))]),
        ],
        vec![complex(
            GroupKind::Cell,
            vec![
                Entity::insert("A", p(0.0, 0.0, 0.0)),
                Entity::insert("S", p(0.0, 0.0, 0.0)),
            ],
        )],
    );
    let b = hatches_in(&back, Some("B"));
    assert_eq!(b.len(), 1);
    assert_eq!(hatch_loops(b[0]).len(), 2);
    let model = hatches_in(&back, None);
    assert_eq!(model.len(), 1);
    assert_eq!(hatch_loops(model[0]).len(), 2);
}

#[test]
fn non_uniformly_scaled_shared_cells_keep_their_own_fills() {
    use std::f64::consts::PI;
    let solid = dgn(
        complex(
            GroupKind::ComplexShape,
            vec![
                line(p(-1.0, 0.0, 0.0), p(1.0, 0.0, 0.0)),
                arc(p(0.0, 0.0, 0.0), 0.0, PI, Vec3::Z),
            ],
        ),
        14,
        Some(0x12_3456),
    );
    let circle = Entity::new(EntityKind::Circle {
        center: p(0.0, 0.3, 0.0),
        radius: 0.1,
        normal: Vec3::Z,
    });
    let at = p(0.0, 0.0, 0.0);
    let back = write_back(
        vec![
            Block::new("SOLID").with_entities(vec![solid]),
            Block::new("HOLES").with_entities(vec![hole_of(dgn(circle, 15, None))]),
        ],
        vec![complex(
            GroupKind::Cell,
            vec![
                scaled_insert("SOLID", at, 2.0),
                scaled_insert("HOLES", at, 2.0),
            ],
        )],
    );
    assert!(hatches_in(&back, None).is_empty());
    assert_eq!(hatches_in(&back, Some("SOLID")).len(), 1);
}

#[test]
fn by_cell_fill_merged_into_a_cell_takes_the_placement_colour() {
    let mut by_cell = dgn(square(0.0, 3.0), 6, None);
    by_cell
        .props
        .insert("dgn.fill_color".into(), Value::Int(0xffff_fffe));
    let solid_at = Entity::insert("SOLID", p(0.0, 0.0, 0.0)).with_color(Color::aci(1));
    let back = write_back(
        vec![
            Block::new("SOLID").with_entities(vec![by_cell]),
            Block::new("HOLES").with_entities(vec![hole_of(dgn(square(1.0, 2.0), 6, None))]),
        ],
        vec![complex(
            GroupKind::Cell,
            vec![solid_at, Entity::insert("HOLES", p(0.0, 0.0, 0.0))],
        )],
    );
    let model = hatches_in(&back, None);
    assert_eq!(model.len(), 1);
    assert_eq!(model[0].color, Color::aci(1));
}

#[test]
fn invisible_placements_draw_no_merged_or_moved_fill() {
    let hidden = |block: &str, at| {
        let mut e = Entity::insert(block, at);
        e.visible = false;
        e
    };
    let back = write_back(
        vec![
            Block::new("SOLID").with_entities(vec![dgn(square(0.0, 3.0), 6, Some(0x12_3456))]),
            Block::new("HOLES").with_entities(vec![hole_of(dgn(square(1.0, 2.0), 6, None))]),
        ],
        vec![
            complex(
                GroupKind::Cell,
                vec![
                    Entity::insert("SOLID", p(0.0, 0.0, 0.0)),
                    Entity::insert("HOLES", p(0.0, 0.0, 0.0)),
                ],
            ),
            hidden("SOLID", p(100.0, 0.0, 0.0)),
            complex(
                GroupKind::Cell,
                vec![
                    Entity::insert("SOLID", p(300.0, 0.0, 0.0)),
                    hidden("HOLES", p(300.0, 0.0, 0.0)),
                ],
            ),
        ],
    );
    let firsts: Vec<_> = hatches_in(&back, None)
        .iter()
        .map(|h| (hatch_loops(h).len(), loop_vertices(&hatch_loops(h)[0])[0]))
        .collect();
    assert_eq!(firsts, vec![(1, (300.0, 0.0, 0.0)), (2, (0.0, 0.0, 0.0))]);
}

#[test]
fn by_cell_fill_of_a_by_level_placement_is_on_the_placement_level() {
    let mut by_cell = on_layer(dgn(square(0.0, 3.0), 6, None), "SOLID-LEVEL");
    by_cell
        .props
        .insert("dgn.fill_color".into(), Value::Int(0xffff_fffe));
    let by_level = |at, layer: &str| {
        Entity::insert("SOLID", at)
            .with_color(Color::ByLayer)
            .on_layer(layer)
    };
    let back = write_back(
        vec![
            Block::new("SOLID").with_entities(vec![by_cell]),
            Block::new("HOLES").with_entities(vec![hole_of(dgn(square(1.0, 2.0), 6, None))]),
        ],
        vec![
            complex(
                GroupKind::Cell,
                vec![
                    by_level(p(0.0, 0.0, 0.0), "CELL-LEVEL"),
                    Entity::insert("HOLES", p(0.0, 0.0, 0.0)),
                ],
            ),
            by_level(p(100.0, 0.0, 0.0), "OTHER-LEVEL"),
        ],
    );
    let model: Vec<_> = hatches_in(&back, None)
        .iter()
        .map(|h| (h.layer.clone().unwrap_or_default(), h.color))
        .collect();
    assert_eq!(
        model,
        vec![
            ("OTHER-LEVEL".to_owned(), Color::ByLayer),
            ("CELL-LEVEL".to_owned(), Color::ByLayer)
        ]
    );
}

#[test]
fn wrapped_complex_shape_fills_only_its_stored_components() {
    let mut shape = dgn(
        complex(
            GroupKind::ComplexShape,
            vec![
                line(p(0.0, 0.0, 0.0), p(4.0, 0.0, 0.0)),
                line(p(4.0, 0.0, 0.0), p(4.0, 4.0, 0.0)),
                line(p(4.0, 4.0, 0.0), p(0.0, 4.0, 0.0)),
                line(p(0.0, 4.0, 0.0), p(0.0, 0.0, 0.0)),
            ],
        ),
        14,
        Some(0x12_3456),
    );
    shape
        .props
        .insert("dgn.stored_components".into(), Value::Int(2));
    let list = written(shape, DxfVersion::R2018);
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(
        loop_vertices(&hatch_loops(&list[0])[0]),
        vec![(0.0, 0.0, 0.0), (4.0, 0.0, 0.0), (4.0, 4.0, 0.0)]
    );
    let (outline, closed) = one_polyline(&list[1..]);
    assert!(closed);
    assert_eq!(outline.len(), 4);
}

#[test]
fn hatch_loops_drop_repeated_points_unless_degenerate() {
    let shape = |vertices: Vec<Vertex>| {
        let poly = Entity::new(EntityKind::Polyline {
            vertices,
            closed: true,
            normal: Vec3::Z,
        });
        dgn(poly, 6, Some(0x12_3456))
    };
    let repeated = shape(vec![
        vtx(0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
        vtx(2.0, 0.0, 0.0, 0.3, 0.0, 0.0),
        vtx(2.0, 0.0, 0.0, 0.5, 0.0, 0.0),
        vtx(2.0, 2.0, 0.0, 0.0, 0.0, 0.0),
        vtx(0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
    ]);
    let list = written(repeated, DxfVersion::R2018);
    assert_eq!(
        loop_vertices(&hatch_loops(&list[0])[0]),
        vec![(0.0, 0.0, 0.0), (2.0, 0.0, 0.5), (2.0, 2.0, 0.0)]
    );
    let dot = shape(vec![Vertex::at(p(1.0, 1.0, 0.0)); 3]);
    let list = written(dot, DxfVersion::R2018);
    assert_eq!(loop_vertices(&hatch_loops(&list[0])[0]).len(), 3);
}

#[test]
fn holes_cut_only_solids_in_the_same_plane() {
    let raised = |a, b| {
        Entity::polyline(
            [(a, a), (b, a), (b, b), (a, b)].map(|(x, y)| p(x, y, 4.0)),
            true,
        )
    };
    let shapes = vec![
        dgn(square(0.0, 5.0), 6, Some(0x123456)),
        hole_of(dgn(raised(1.0, 2.0), 6, None)),
        dgn(raised(0.0, 5.0), 6, Some(0x654321)),
    ];
    let output = write_back(vec![], vec![complex(GroupKind::Cell, shapes)]);
    let fills = hatches_in(&output, None);
    assert_eq!(fills.len(), 2);
    for (fill, z, count) in [(fills[0], 0.0, 1), (fills[1], 4.0, 2)] {
        let loops = hatch_loops(fill);
        assert_eq!(loops.len(), count);
        for boundary in loops {
            let HatchEdge::Polyline { vertices, .. } = &boundary.edges[0] else {
                panic!("polyline")
            };
            assert!(vertices.iter().all(|v| v.position.z == z));
        }
    }
}

fn shared_fill_array(rows: u16, columns: u16) -> Document {
    let at = p(0.0, 0.0, 0.0);
    let mut array = Entity::insert("SOLID", p(100.0, 0.0, 0.0));
    if let EntityKind::Insert {
        rows: r,
        columns: c,
        row_spacing,
        column_spacing,
        ..
    } = &mut array.kind
    {
        *r = rows.into();
        *c = columns.into();
        *row_spacing = 20.0;
        *column_spacing = 10.0;
    }
    let mut doc = Document::default();
    doc.blocks = vec![
        Block::new("SOLID").with_entities(vec![dgn(square(0.0, 5.0), 6, Some(0x123456))]),
        Block::new("HOLES").with_entities(vec![hole_of(dgn(square(1.0, 2.0), 6, None))]),
    ];
    let cell = complex(
        GroupKind::Cell,
        vec![Entity::insert("SOLID", at), Entity::insert("HOLES", at)],
    );
    doc.models
        .push(Model::new("Model", ModelKind::Model).with_entities(vec![cell, array]));
    doc
}

#[test]
fn every_array_member_retains_the_absorbed_block_fill() {
    let (text, warnings) =
        cadkit_dxf::write_with_report(&shared_fill_array(2, 2), DxfVersion::R2018).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let doc = read(text.as_bytes());
    let fills = hatches_in(&doc, None);
    assert_eq!(fills.len(), 5);
    assert_eq!(hatch_loops(fills[4]).len(), 2);
    let origins: Vec<_> = fills[..4]
        .iter()
        .map(|e| loop_vertices(&hatch_loops(e)[0])[0])
        .collect();
    assert_eq!(
        origins,
        [
            (100., 0., 0.),
            (110., 0., 0.),
            (100., 20., 0.),
            (110., 20., 0.)
        ]
    );
}

#[test]
fn shared_fill_arrays_respect_the_document_work_limit() {
    assert!(matches!(
        cadkit_dxf::write(&shared_fill_array(2048, 2048), DxfVersion::R2018),
        Err(Error::LimitExceeded {
            limit: LimitKind::Work,
            ..
        })
    ));
}
