//! Opt-in restoration of edited straight DXF paths into a new R2018 drawing.

use std::path::{Path, PathBuf};

use cadkit::{Document, DxfVersion, Entity, EntityKind, LengthUnit, Point3};
use cadkit_certified::{Curve, Point2};
use cadkit_restore::{Restoration, restore_with_join};
use clap::Args;

use super::certified::{Precision, Profile, curves, read_proof, write_new};
use super::{Cli, CliError, load, print_json, read_options};

#[derive(Args, Debug)]
pub(super) struct Arguments {
    /// Edited straight-edge DXF, in the original drawing units.
    edited: PathBuf,
    /// Independent original DWG or DXF used for certification.
    #[arg(long, value_name = "FILE")]
    source: PathBuf,
    /// Retained certificate from the original export.
    #[arg(long, value_name = "FILE")]
    certificate: PathBuf,
    /// Validate the proposed R2018 DXF in memory and print the report without writing files.
    #[arg(long, conflicts_with_all = ["output", "report"], required_unless_present = "output")]
    dry_run: bool,
    /// New R2018 DXF path. Existing files are never overwritten.
    #[arg(long, value_name = "FILE", required_unless_present = "dry_run")]
    output: Option<PathBuf>,
    /// Also save the JSON report to a new file alongside the output.
    #[arg(long, value_name = "FILE", requires = "output")]
    report: Option<PathBuf>,
    #[command(flatten)]
    precision: Precision,
}

fn rejected(e: impl std::fmt::Display) -> CliError {
    CliError::Failure(format!("cannot restore geometry: {e}"))
}

fn same_style(a: &Entity, b: &Entity) -> bool {
    a.layer.as_deref().unwrap_or("0") == b.layer.as_deref().unwrap_or("0")
        && a.color == b.color
        && a.linetype == b.linetype
        && a.lineweight == b.lineweight
        && a.visible == b.visible
        && a.attributes == b.attributes
}

fn geometry(curve: &Curve, closed: bool) -> EntityKind {
    let point = |p: &Point2| Point3::new(p.x, p.y, 0.);
    match curve {
        Curve::Line([a, b]) => Entity::line(point(a), point(b)).kind,
        Curve::Polyline(p) => {
            let closed = closed && p.first() == p.last();
            Entity::polyline(
                p.iter().take(p.len() - usize::from(closed)).map(point),
                closed,
            )
            .kind
        }
        Curve::Spline(s) => EntityKind::Spline {
            degree: u32::from(s.degree),
            knots: s.knots.clone(),
            control_points: s.control_points.iter().map(point).collect(),
            weights: s.weights.clone(),
            fit_points: Vec::new(),
            closed: false,
        },
    }
}

fn encode(
    cli: &Cli,
    doc: &mut Document,
    edited: &[Curve],
    result: &Restoration,
) -> Result<Vec<u8>, CliError> {
    let entities = &mut doc.model_space_mut().entities;
    let mut out = Vec::with_capacity(result.curves.len());
    for (&i, curve) in result.origins.iter().zip(&result.curves) {
        let mut entity = entities
            .get(i)
            .ok_or_else(|| rejected("entity mapping"))?
            .clone();
        if edited.get(i) != Some(curve) {
            let closed = matches!(entity.kind, EntityKind::Polyline { closed: true, .. });
            entity.kind = geometry(curve, closed);
        }
        out.push(entity);
    }
    *entities = out;
    let options = cadkit::dxf::WriteOptions::new(DxfVersion::R2018);
    let bytes = cadkit::to_dxf_bytes(doc, &options).map_err(rejected)?;
    let decoded = cadkit::read_with(&bytes, &read_options(cli)).map_err(rejected)?;
    if curves(&decoded, Profile::Restored)? != result.curves
        || decoded.units.unit != doc.units.unit
        || !doc
            .model_space()
            .into_iter()
            .flat_map(|m| &m.entities)
            .zip(decoded.model_space().into_iter().flat_map(|m| &m.entities))
            .all(|(a, b)| same_style(a, b))
    {
        return Err(rejected(
            "geometry, units or entity style changed during DXF replay",
        ));
    }
    Ok(bytes)
}

pub(super) fn run(cli: &Cli, args: &Arguments) -> Result<(), CliError> {
    if args.certificate == Path::new("-")
        || (args.edited == Path::new("-") && args.source == Path::new("-"))
        || args
            .output
            .iter()
            .chain(&args.report)
            .any(|p| p == Path::new("-"))
        || (args.output.is_some() && args.output == args.report)
    {
        return Err(CliError::Usage(
            "supply distinct certificate and output file paths and at most one drawing on stdin"
                .into(),
        ));
    }
    let original = load(cli, &args.source)?;
    let source = curves(&original, Profile::Source)?;
    let proof = read_proof(cli, &args.certificate)?;
    let mut doc = load(cli, &args.edited)?;
    if original.units.unit != LengthUnit::Unitless
        && doc.units.unit != LengthUnit::Unitless
        && original.units.unit != doc.units.unit
    {
        return Err(rejected("drawing units differ"));
    }
    let edited = curves(&doc, Profile::Edited)?;
    let entities = &doc.model_space_mut().entities;
    if entities.len() != edited.len() {
        return Err(rejected("model path count"));
    }
    let result = restore_with_join(&source, &edited, &proof, args.precision.policy(), |i, j| {
        entities
            .get(i)
            .zip(entities.get(j))
            .is_some_and(|(a, b)| same_style(a, b) && a.props == b.props && a.attributes.is_empty())
    })
    .map_err(rejected)?;
    let bytes = encode(cli, &mut doc, &edited, &result)?;
    let report = serde_json::to_value(&result.report).map_err(rejected)?;
    if let Some(path) = &args.output {
        let json = serde_json::to_vec_pretty(&report).map_err(rejected)?;
        write_new(
            path,
            &bytes,
            args.report.as_deref().map(|p| (p, json.as_slice())),
        )?;
    }
    print_json(&report)
}
