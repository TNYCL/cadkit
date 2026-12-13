//! Closed-profile adapter for certified planar R12 export and proof replay.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use cadkit::{Document, DxfVersion, Entity, EntityKind, Format, ModelKind, Point3, Vec3};
use cadkit_certified::{Certificate, Curve, MAX_EDGES, MAX_PATHS, NurbsCurve, Options, Point2};
use clap::Args;

use super::{Cli, CliError, failure, load, load_bytes, parse_tolerance, print_json, read_options};

const MAX_PROOF_BYTES: u64 = 16 << 20;

#[derive(Args, Debug)]
pub(super) struct Arguments {
    /// Source DWG or DXF, with one model containing only supported XY paths.
    input: PathBuf,
    /// R12 DXF file. Certify creates a new file, verify reads an existing one.
    output: PathBuf,
    /// JSON proof file. Contains a copy of the source geometry.
    #[arg(long, value_name = "FILE")]
    certificate: PathBuf,
    #[command(flatten)]
    precision: Precision,
}

#[derive(Args, Debug)]
pub(super) struct Precision {
    /// Maximum Euclidean deviation in drawing units.
    #[arg(long, default_value = "0.01", value_parser = parse_tolerance)]
    max_error: f64,
    /// Also bound movement of each transverse crossing, in drawing units.
    #[arg(long, value_parser = parse_tolerance)]
    max_crossing_shift: Option<f64>,
    /// Coarsest grid spacing in drawing units.
    #[arg(long, default_value = "0.01", value_parser = parse_tolerance)]
    grid: f64,
    /// Number of additional tenfold refinements allowed.
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u8).range(0..=12))]
    refinements: u8,
}

impl Precision {
    pub(super) fn policy(&self) -> Options {
        Options {
            max_error: self.max_error,
            max_crossing_shift: self.max_crossing_shift,
            grid: self.grid,
            refinements: self.refinements,
        }
    }
}

impl Arguments {
    fn policy(&self) -> Result<Options, CliError> {
        if self.output == Path::new("-")
            || self.certificate == Path::new("-")
            || self.output == self.certificate
        {
            return Err(CliError::Usage(
                "supply distinct R12 DXF and certificate file paths".into(),
            ));
        }
        Ok(self.precision.policy())
    }
}

fn rejected(e: impl std::fmt::Display) -> CliError {
    CliError::Failure(format!("geometry not certified: {e}"))
}

fn xy(p: Point3) -> Result<Point2, CliError> {
    if p.z != 0. || !p.x.is_finite() || !p.y.is_finite() {
        return Err(rejected("expected finite points on the XY plane"));
    }
    Ok(Point2::new(p.x, p.y))
}

fn path(entity: &Entity, remaining: &mut usize) -> Result<Curve, CliError> {
    let consume = |remaining: &mut usize, count| -> Result<(), CliError> {
        *remaining = remaining
            .checked_sub(count)
            .ok_or_else(|| rejected("point limit"))?;
        Ok(())
    };
    if [
        "dxf.thickness",
        "dwg.thickness",
        "dxf.polyline_fit",
        "dwg.polyline_fit",
    ]
    .iter()
    .any(|key| entity.props.contains_key(*key))
    {
        return Err(rejected("thickness and fitted polylines are unsupported"));
    }
    match &entity.kind {
        EntityKind::Line { start, end } => {
            consume(remaining, 2)?;
            Ok(Curve::Line([xy(*start)?, xy(*end)?]))
        }
        EntityKind::Polyline {
            vertices,
            closed,
            normal,
        } if *normal == Vec3::Z => {
            consume(remaining, vertices.len())?;
            let mut points = Vec::with_capacity(vertices.len());
            for v in vertices {
                if v.bulge != 0. || v.start_width != 0. || v.end_width != 0. {
                    return Err(rejected("bulges and widths are unsupported"));
                }
                points.push(xy(v.position)?);
            }
            if *closed {
                consume(remaining, 1)?;
                points.push(*points.first().ok_or_else(|| rejected("empty ring"))?);
            }
            Ok(Curve::Polyline(points))
        }
        EntityKind::Spline {
            degree,
            knots,
            control_points,
            weights,
            fit_points,
            closed: false,
        } if fit_points.is_empty() && (1..=3).contains(degree) => {
            let count = control_points.len();
            consume(remaining, count)?;
            if knots.len() != count + *degree as usize + 1
                || (!weights.is_empty() && weights.len() != count)
            {
                return Err(rejected("spline knot or weight count"));
            }
            Ok(Curve::Spline(NurbsCurve {
                degree: *degree as u8,
                control_points: control_points
                    .iter()
                    .copied()
                    .map(xy)
                    .collect::<Result<_, _>>()?,
                weights: if weights.is_empty() {
                    vec![1.; count]
                } else {
                    weights.clone()
                },
                knots: knots.clone(),
                periodic: false,
            }))
        }
        _ => Err(rejected(format!(
            "unsupported {} geometry",
            entity.kind.type_name()
        ))),
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Profile {
    Source,
    Export,
    Edited,
    Restored,
}

pub(super) fn curves(doc: &Document, profile: Profile) -> Result<Vec<Curve>, CliError> {
    if !doc.warnings.is_empty()
        || doc
            .blocks
            .iter()
            .any(|b| b.is_xref || !b.entities.is_empty())
    {
        return Err(rejected(
            "reader warnings, block geometry or external references",
        ));
    }
    if !matches!(doc.source.format, Format::Dwg | Format::Dxf)
        || (profile == Profile::Export
            && (doc.source.format != Format::Dxf || doc.source.version != "AC1009"))
    {
        return Err(rejected("expected a DWG/DXF source and an R12 DXF result"));
    }
    if matches!(profile, Profile::Edited | Profile::Restored)
        && (doc.source.format != Format::Dxf
            || (profile == Profile::Restored && doc.source.version != "AC1032"))
    {
        return Err(rejected("expected DXF edits and R2018 DXF restoration"));
    }
    let mut models = doc.models.iter().filter(|m| !m.entities.is_empty());
    let Some(model) = models.next() else {
        return if matches!(profile, Profile::Edited | Profile::Restored) {
            Ok(Vec::new())
        } else {
            Err(rejected("empty drawing"))
        };
    };
    if model.kind != ModelKind::Model || models.next().is_some() || model.entities.len() > MAX_PATHS
    {
        return Err(rejected(
            "expected a single populated model within the path limit",
        ));
    }
    let mut remaining = if profile != Profile::Source {
        MAX_EDGES + MAX_PATHS
    } else {
        MAX_EDGES
    };
    model
        .entities
        .iter()
        .map(|e| path(e, &mut remaining))
        .collect()
}

fn vertices(doc: &Document) -> Result<Vec<Vec<Point2>>, CliError> {
    curves(doc, Profile::Export)?
        .into_iter()
        .map(|curve| match curve {
            Curve::Line(p) => Ok(p.to_vec()),
            Curve::Polyline(p) => Ok(p),
            Curve::Spline(_) => Err(rejected("expected straight output edges")),
        })
        .collect()
}

fn replace_paths(doc: &mut Document, polylines: &[Vec<Point2>]) -> Result<(), CliError> {
    let point = |p: &Point2| Point3::new(p.x, p.y, 0.);
    let entities = &mut doc.model_space_mut().entities;
    if entities.len() != polylines.len() {
        return Err(rejected("model path count"));
    }
    for (entity, points) in entities.iter_mut().zip(polylines) {
        entity.kind = match (&entity.kind, points.as_slice()) {
            (EntityKind::Line { .. }, [a, b]) => Entity::line(point(a), point(b)).kind,
            (EntityKind::Polyline { closed: true, .. }, [rest @ .., _]) => {
                Entity::polyline(rest.iter().map(point), true).kind
            }
            _ => Entity::polyline(points.iter().map(point), false).kind,
        };
    }
    Ok(())
}

fn report(proof: &Certificate) -> Result<(), CliError> {
    print_json(&serde_json::json!({
        "verified": true, "version": proof.version, "paths": proof.paths.len(),
        "edges": proof.paths.iter().map(|p| p.ends.len()).sum::<usize>(),
        "crossings": proof.crossings.len(), "grid": proof.grid, "level": proof.level,
        "max_error": proof.max_error, "error_bound": proof.error_bound,
        "max_crossing_shift": proof.max_crossing_shift,
        "crossing_shift_bound": proof.crossings.iter().map(|c| c.shift_bound).fold(0.0, f64::max),
    }))
}

pub(super) fn write_new(
    path: &Path,
    dxf: &[u8],
    sidecar: Option<(&Path, &[u8])>,
) -> Result<(), CliError> {
    let mut output = File::create_new(path).map_err(|e| failure(path, &e))?;
    let mut extra = match sidecar
        .map(|(p, data)| {
            File::create_new(p)
                .map(|file| (file, p, data))
                .map_err(|e| failure(p, &e))
        })
        .transpose()
    {
        Ok(file) => file,
        Err(e) => {
            drop(output);
            let _ = std::fs::remove_file(path);
            return Err(e);
        }
    };
    let result = output
        .write_all(dxf)
        .map_err(|e| failure(path, &e))
        .and_then(|()| {
            if let Some((file, p, data)) = &mut extra {
                file.write_all(data).map_err(|e| failure(p, &e))?;
            }
            Ok(())
        });
    if result.is_err() {
        drop(output);
        let _ = std::fs::remove_file(path);
        if let Some((file, p, _)) = extra {
            drop(file);
            let _ = std::fs::remove_file(p);
        }
    }
    result
}

pub(super) fn certify(cli: &Cli, args: &Arguments) -> Result<(), CliError> {
    let policy = args.policy()?;
    let mut doc = load(cli, &args.input)?;
    let source = curves(&doc, Profile::Source)?;
    let result = cadkit_certified::certify(&source, policy).map_err(rejected)?;
    replace_paths(&mut doc, &result.polylines)?;
    let options = cadkit::dxf::WriteOptions::new(DxfVersion::R12);
    let bytes = cadkit::to_dxf_bytes(&doc, &options).map_err(rejected)?;
    let json = serde_json::to_vec(&result.certificate).map_err(rejected)?;
    let limits = read_options(cli);
    if json.len() as u64 > MAX_PROOF_BYTES.min(limits.limits.max_input_bytes) {
        return Err(rejected("certificate byte limit"));
    }
    // Bellekteki taslak yerine diske gidecek iki bayt dizisini bağımsız olarak tekrar oku.
    let decoded = cadkit::read_with(&bytes, &limits).map_err(rejected)?;
    let proof = serde_json::from_slice(&json).map_err(rejected)?;
    cadkit_certified::verify(&source, &vertices(&decoded)?, &proof, policy).map_err(rejected)?;
    write_new(&args.output, &bytes, Some((&args.certificate, &json)))?;
    report(&proof)
}

pub(super) fn read_proof(cli: &Cli, path: &Path) -> Result<Certificate, CliError> {
    let limit = MAX_PROOF_BYTES.min(read_options(cli).limits.max_input_bytes);
    let bytes = load_bytes(path, limit)?;
    serde_json::from_slice(&bytes).map_err(rejected)
}

pub(super) fn verify(cli: &Cli, args: &Arguments) -> Result<(), CliError> {
    let policy = args.policy()?;
    let source = curves(&load(cli, &args.input)?, Profile::Source)?;
    let output = vertices(&load(cli, &args.output)?)?;
    let proof = read_proof(cli, &args.certificate)?;
    cadkit_certified::verify(&source, &output, &proof, policy).map_err(rejected)?;
    report(&proof)
}
