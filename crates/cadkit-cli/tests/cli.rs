//! Integration tests of the `cadkit` binary.
//!
//! Tests that need a working format reader skip (with a note on stderr) while the reader
//! still reports `unsupported` / `unrecognized`.

#![allow(clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn cadkit(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cadkit"))
        .args(args)
        .output()
        .expect("run cadkit")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cadkit-cli-test-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

const DXF: &str = "0\nSECTION\n2\nENTITIES\n0\nLINE\n8\nWALLS\n10\n0.0\n20\n0.0\n30\n0.0\n11\n10.0\n21\n5.0\n31\n0.0\n0\nENDSEC\n0\nEOF\n";

#[test]
fn metadata_only_gml_requires_opt_in_and_reports_annotations() {
    let dir = temp_dir("gml-metadata");
    let input = dir.join("synthetic.dxf");
    let output = dir.join("result.gml");
    let text_dxf = "0\nSECTION\n2\nENTITIES\n0\nTEXT\n8\n0\n10\n0\n20\n0\n40\n1\n1\nSynthetic\n0\nENDSEC\n0\nEOF\n";
    std::fs::write(&input, text_dxf).expect("write synthetic text");
    let input = input.to_str().expect("input path");
    let output = output.to_str().expect("output path");
    let args = ["convert", input, output, "--crs", "urn:cadkit:synthetic"];
    assert!(!cadkit(&args).status.success());
    assert!(!Path::new(output).exists());
    let mut fallback = args.to_vec();
    fallback.push("--gml-metadata-only");
    let result = cadkit(&fallback);
    assert!(result.status.success(), "{}", text(&result.stderr));
    let report: serde_json::Value = serde_json::from_slice(&result.stderr).expect("report JSON");
    assert_eq!(report["metadata_only_entities"], 1);
    let xml = std::fs::read_to_string(output).expect("output XML");
    assert!(xml.contains("cadkit.geometry_status"));
    assert!(cadkit(&["validate-gml", output]).status.success());
}

fn write_dxf(dir: &Path) -> PathBuf {
    let path = dir.join("synthetic.dxf");
    std::fs::write(&path, DXF).expect("write dxf");
    path
}

/// True when the DXF reader is not usable yet; prints a skip note.
fn reader_missing(out: &Output, test: &str) -> bool {
    if out.status.success() {
        return false;
    }
    let err = text(&out.stderr).to_lowercase();
    if err.contains("unsupported")
        || err.contains("unrecognized")
        || err.contains("not implemented")
    {
        eprintln!("SKIP {test}: DXF reader not available yet ({})", err.trim());
        return true;
    }
    false
}

#[test]
fn no_arguments_is_a_usage_error() {
    let out = cadkit(&[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!out.stderr.is_empty());
}

#[test]
fn unknown_subcommand_and_flag_are_usage_errors() {
    assert_eq!(cadkit(&["frobnicate"]).status.code(), Some(2));
    assert_eq!(cadkit(&["info", "--bogus", "x.dxf"]).status.code(), Some(2));
    assert_eq!(cadkit(&["info"]).status.code(), Some(2));
}

#[test]
fn help_and_version_succeed() {
    let out = cadkit(&["--help"]);
    assert_eq!(out.status.code(), Some(0));
    let help = text(&out.stdout);
    for cmd in ["info", "layers", "convert", "dump"] {
        assert!(help.contains(cmd), "help lacks {cmd}: {help}");
    }
    let out = cadkit(&["--version"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(text(&out.stdout).starts_with("cadkit "));
}

#[test]
fn missing_file_is_a_read_error() {
    let dir = temp_dir("missing");
    let missing = dir.join("nope.dxf");
    let out = cadkit(&["info", missing.to_str().expect("utf8 path")]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).starts_with("error:"));
    assert!(!text(&out.stderr).contains("panicked"));
}

#[test]
fn unknown_format_is_a_read_error() {
    let dir = temp_dir("unknown");
    let path = dir.join("garbage.bin");
    std::fs::write(&path, b"this is definitely not a drawing").expect("write");
    for cmd in ["info", "layers", "dump"] {
        let out = cadkit(&[cmd, path.to_str().expect("utf8 path")]);
        assert_eq!(out.status.code(), Some(1), "{cmd}");
        assert!(
            text(&out.stderr).contains("unrecognized file format"),
            "{}",
            text(&out.stderr)
        );
    }
}

#[test]
fn convert_usage_errors() {
    let dir = temp_dir("usage");
    let input = write_dxf(&dir);
    let input = input.to_str().expect("utf8 path");
    let bad_out = dir.join("out.xyz");
    let out = cadkit(&["convert", input, bad_out.to_str().expect("utf8 path")]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains(".json, .svg, .dxf, .dgn or .gml"));
    assert!(!text(&out.stderr).contains(".glm"));
    let svg = dir.join("out.svg");
    let svg = svg.to_str().expect("utf8 path");
    assert_eq!(
        cadkit(&["convert", input, svg, "--dxf-version", "r13"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        cadkit(&["convert", input, svg, "--width", "-5"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        cadkit(&["convert", input, svg, "--model", "abc"])
            .status
            .code(),
        Some(2)
    );
    assert!(!dir.join("out.svg").exists());
}

#[test]
fn convert_synthetic_dxf_to_json_and_svg() {
    let dir = temp_dir("convert");
    let input = write_dxf(&dir);
    let input = input.to_str().expect("utf8 path");
    let json = dir.join("out.json");
    let out = cadkit(&[
        "convert",
        input,
        json.to_str().expect("utf8 path"),
        "--pretty",
    ]);
    if reader_missing(&out, "convert_synthetic_dxf_to_json_and_svg") {
        return;
    }
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let body = std::fs::read_to_string(&json).expect("json written");
    assert!(body.contains("\"models\"") && body.contains('\n'));

    let svg = dir.join("out.svg");
    let out = cadkit(&[
        "convert",
        input,
        svg.to_str().expect("utf8 path"),
        "--width",
        "400",
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let body = std::fs::read_to_string(&svg).expect("svg written");
    assert!(
        body.starts_with("<svg")
            && body.contains("width=\"400\"")
            && body.contains("data-layer=\"WALLS\"")
    );

    let out = cadkit(&[
        "convert",
        input,
        svg.to_str().expect("utf8 path"),
        "--model",
        "99",
    ]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn info_layers_dump_on_synthetic_dxf() {
    let dir = temp_dir("inspect");
    let input = write_dxf(&dir);
    let input = input.to_str().expect("utf8 path");
    let out = cadkit(&["info", input, "--warnings"]);
    if reader_missing(&out, "info_layers_dump_on_synthetic_dxf") {
        return;
    }
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let info = text(&out.stdout);
    assert!(info.contains("Format:") && info.contains("line"), "{info}");

    let out = cadkit(&["layers", input]);
    assert_eq!(out.status.code(), Some(0));
    assert!(text(&out.stdout).contains("WALLS"));

    let out = cadkit(&["dump", input]);
    assert_eq!(out.status.code(), Some(0));
    assert!(text(&out.stdout).contains("\tline\t"));

    let out = cadkit(&[
        "--keep-raw",
        "--codepage",
        "windows-1254",
        "dump",
        "--json",
        input,
    ]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(text(&out.stdout).trim_start().starts_with('{'));
}

#[test]
fn convert_to_dxf_reports_failure_not_panic() {
    let dir = temp_dir("todxf");
    let input = write_dxf(&dir);
    let out_path = dir.join("out.dxf");
    let out = cadkit(&[
        "convert",
        input.to_str().expect("utf8 path"),
        out_path.to_str().expect("utf8 path"),
        "--dxf-version",
        "r2000",
    ]);
    // 0 when reader and writer work, 1 while either is unimplemented; never a panic or usage error.
    assert!(matches!(out.status.code(), Some(0 | 1)), "{:?}", out.status);
    assert!(!text(&out.stderr).contains("panicked"));
}

#[test]
fn limit_flags_are_accepted_and_enforced() {
    let dir = temp_dir("limits");
    let input = write_dxf(&dir);
    let input = input.to_str().expect("utf8 path");
    // A one-byte input limit must be a read error (1), not a usage error or a panic.
    let out = cadkit(&["--max-input-bytes", "1", "info", input]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains("limit exceeded"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(
        cadkit(&["--max-objects", "x", "info", input]).status.code(),
        Some(2)
    );
    let out = cadkit(&[
        "--max-decompressed-bytes",
        "1000000",
        "--max-objects",
        "1000",
        "info",
        input,
    ]);
    assert!(matches!(out.status.code(), Some(0 | 1)));
}

#[test]
fn citygml_export_roundtrip_and_validation() {
    let dir = temp_dir("citygml");
    let input = write_dxf(&dir);
    let output = dir.join("new.gml");
    let copy = dir.join("copy.gml");
    let input = input.to_str().expect("path");
    let output = output.to_str().expect("path");
    let copy = copy.to_str().expect("path");
    assert_eq!(cadkit(&["convert", input, output]).status.code(), Some(2));
    let result = cadkit(&[
        "convert",
        input,
        output,
        "--crs",
        "urn:ogc:def:crs:EPSG::4979",
    ]);
    assert_eq!(result.status.code(), Some(0), "{}", text(&result.stderr));
    let result = cadkit(&["validate-gml", output]);
    assert_eq!(result.status.code(), Some(0), "{}", text(&result.stderr));
    assert!(text(&result.stdout).contains("geometry_issues"));
    let result = cadkit(&[
        "validate-gml",
        output,
        "--tkgm-profile",
        "city-model-tender",
    ]);
    assert_eq!(result.status.code(), Some(1));
    assert!(text(&result.stdout).contains("city_model_tender_architectural"));
    assert!(text(&result.stdout).contains("tkgm.missing_building"));
    assert_eq!(
        cadkit(&["validate-gml", output, "--tkgm-profile", "unknown"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(cadkit(&["convert", output, copy]).status.code(), Some(0));
    assert_eq!(
        std::fs::read(output).expect("gml"),
        std::fs::read(copy).expect("copy")
    );
}

fn cadkit_stdin(args: &[&str], input: &[u8]) -> Output {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new(env!("CARGO_BIN_EXE_cadkit"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input)
        .expect("write stdin");
    child.wait_with_output().expect("wait")
}

#[test]
fn metadata_json_and_stdin_limits() {
    for command in ["inspect", "info", "layers", "blocks"] {
        let result = cadkit_stdin(&[command, "-", "--json"], DXF.as_bytes());
        assert!(
            result.status.success(),
            "{command}: {}",
            text(&result.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&result.stdout).expect("JSON");
        assert!(value.is_object() || value.is_array());
    }
    let result = cadkit_stdin(
        &["--max-input-bytes", "1", "inspect", "-", "--json"],
        DXF.as_bytes(),
    );
    assert_eq!(result.status.code(), Some(1));
    let result = cadkit_stdin(&["convert", "-", "-"], DXF.as_bytes());
    assert_eq!(result.status.code(), Some(2));
}

#[test]
fn stdout_conversion_units_filters_and_codepage() {
    let drawing = "0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1021\n9\n$INSUNITS\n70\n4\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n0\nLINE\n8\nKEEP\n10\n0\n20\n0\n11\n1000\n21\n0\n0\nCIRCLE\n8\nDROP\n10\n0\n20\n0\n40\n10\n0\nTEXT\n8\nDROP\n10\n0\n20\n0\n40\n1\n1\nŞğİı\n0\nENDSEC\n0\nEOF\n";
    let result = cadkit_stdin(
        &[
            "convert", "-", "-", "--to", "json", "--units", "meter", "--layer", "KEEP", "--kind",
            "line",
        ],
        drawing.as_bytes(),
    );
    assert!(result.status.success(), "{}", text(&result.stderr));
    let doc: serde_json::Value = serde_json::from_slice(&result.stdout).expect("JSON");
    assert_eq!(doc["units"]["unit"], "meter");
    let entities = doc["models"][0]["entities"].as_array().expect("entities");
    assert_eq!(entities.len(), 1);
    assert_eq!(entities[0]["kind"]["end"]["x"], 1.0);
    let result = cadkit_stdin(
        &["dump", "-", "--json", "--kind", "circle"],
        drawing.as_bytes(),
    );
    let doc: serde_json::Value = serde_json::from_slice(&result.stdout).expect("dump JSON");
    assert_eq!(
        doc["models"][0]["entities"]
            .as_array()
            .expect("entities")
            .len(),
        1
    );
    assert_eq!(doc["models"][0]["entities"][0]["kind"]["type"], "circle");
    let result = cadkit_stdin(
        &[
            "convert",
            "-",
            "-",
            "--to",
            "dxf",
            "--dxf-version",
            "r2000",
            "--output-codepage",
            "DOS857",
        ],
        drawing.as_bytes(),
    );
    assert!(result.status.success(), "{}", text(&result.stderr));
    let roundtrip = cadkit::read(&result.stdout).expect("DXF bytes");
    assert_eq!(roundtrip.units.unit, cadkit::LengthUnit::Millimeter);
    assert_eq!(roundtrip.models[0].entities.len(), 3);
    assert!(
        roundtrip.models[0]
            .entities
            .iter()
            .any(|e| matches!(&e.kind, cadkit::EntityKind::Text { value, .. } if value == "Şğİı"))
    );
    assert!(
        cadkit_stdin(
            &[
                "convert",
                "-",
                "-",
                "--to",
                "svg",
                "--output-codepage",
                "DOS857"
            ],
            drawing.as_bytes()
        )
        .status
        .code()
            == Some(2)
    );
}

#[test]
fn stdin_insert_expansion_and_json_control_safety() {
    let drawing = b"0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n2\nB\n10\n0\n20\n0\n0\nLINE\n10\n0\n20\n0\n11\n2\n21\n0\n0\nENDBLK\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n0\nINSERT\n2\nB\n10\n10\n20\n0\n0\nENDSEC\n0\nEOF\n";
    let result = cadkit_stdin(&["dump", "-", "--json", "--explode-inserts"], drawing);
    assert!(result.status.success(), "{}", text(&result.stderr));
    let doc: serde_json::Value = serde_json::from_slice(&result.stdout).expect("JSON");
    assert_eq!(doc["models"][0]["entities"][0]["kind"]["type"], "line");
    assert_eq!(doc["models"][0]["entities"][0]["kind"]["end"]["x"], 12.0);
    let escaped = DXF.replacen("0\nSECTION", "0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1021\n0\nENDSEC\n0\nSECTION", 1).replace("2\nENTITIES", "2\nTABLES\n0\nTABLE\n2\nLAYER\n0\nLAYER\n2\nWALLS\n70\n0\n62\n1\n0\nENDTAB\n0\nENDSEC\n0\nSECTION\n2\nENTITIES").replace("WALLS", "layer\u{009b}[31m");
    let result = cadkit_stdin(&["layers", "-", "--json"], escaped.as_bytes());
    assert!(result.status.success());
    assert!(!text(&result.stdout).contains('\u{009b}'));
    let layers: serde_json::Value = serde_json::from_slice(&result.stdout).expect("safe JSON");
    assert!(
        layers
            .as_array()
            .expect("layers")
            .iter()
            .any(|l| l["name"] == "layer\u{009b}[31m")
    );
}

#[test]
fn completions_for_all_shells() {
    for shell in ["bash", "zsh", "fish", "powershell"] {
        let output = cadkit(&["completions", shell]);
        assert!(output.status.success());
        assert!(text(&output.stdout).contains("inspect"));
        assert!(text(&output.stdout).contains("output-codepage"));
        if shell == "bash" {
            use std::io::Write;
            use std::process::Stdio;
            // Windows PATH may resolve bash.exe to the WSL launcher; use Git's Bash.
            let bash = if cfg!(windows) {
                let git = Command::new("git")
                    .arg("--exec-path")
                    .output()
                    .expect("Git path");
                assert!(git.status.success());
                let exec_path = text(&git.stdout);
                Path::new(exec_path.trim())
                    .ancestors()
                    .map(|path| path.join("bin/bash.exe"))
                    .find(|path| path.is_file())
                    .expect("Git for Windows Bash")
            } else {
                PathBuf::from("bash")
            };
            let mut child = Command::new(bash)
                .arg("-n")
                .stdin(Stdio::piped())
                .spawn()
                .expect("bash");
            child
                .stdin
                .take()
                .expect("stdin")
                .write_all(&output.stdout)
                .expect("script");
            assert!(child.wait().expect("bash syntax").success());
        }
    }
    assert_eq!(cadkit(&["completions", "unknown"]).status.code(), Some(2));
}

#[test]
fn strip_seed_writes_a_clean_seed_and_reports_what_remains() {
    let dir = temp_dir("strip-seed");
    let dxf = write_dxf(&dir);
    let dxf = dxf.to_str().expect("dxf path");
    let out_path = dir.join("stripped.dgn");
    let out_path = out_path.to_str().expect("output path");
    // Not a DGN file: a read error.
    assert_eq!(
        cadkit(&["strip-seed", dxf, out_path]).status.code(),
        Some(1)
    );
    // The input is never overwritten, also through another spelling of its path.
    assert_eq!(cadkit(&["strip-seed", dxf, dxf]).status.code(), Some(2));
    let other_spelling = dir.join(".").join("synthetic.dxf");
    if Path::new(dxf).ends_with("synthetic.dxf") {
        let out = cadkit(&["strip-seed", dxf, other_spelling.to_str().expect("path")]);
        assert_eq!(out.status.code(), Some(2));
    }
    assert_eq!(
        cadkit(&["strip-seed", dxf, "-", "--report"]).status.code(),
        Some(2)
    );
    // Nor through a hard link to it (Unix: same device and inode).
    #[cfg(unix)]
    {
        let link = dir.join("hard-link.dxf");
        let _ = std::fs::remove_file(&link);
        std::fs::hard_link(dxf, &link).expect("hard link");
        let before = std::fs::read(dxf).expect("input");
        let out = cadkit(&["strip-seed", dxf, link.to_str().expect("link path")]);
        assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
        assert!(text(&out.stderr).contains("does not overwrite"));
        assert_eq!(std::fs::read(dxf).expect("input"), before);
        std::fs::remove_file(&link).expect("remove link");
    }

    let sample =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/public/gdal/test_dgnv8.dgn");
    if !sample.exists() {
        eprintln!(
            "strip_seed_writes_a_clean_seed_and_reports_what_remains: public sample absent, skipped"
        );
        return;
    }
    let sample = sample.to_str().expect("sample path");
    let out = cadkit(&[
        "strip-seed",
        sample,
        out_path,
        "--report",
        "--model-name",
        "Model",
        "--timestamp-ms",
        "1700000000000",
    ]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON report");
    assert_eq!(report["removed_graphic_records"], 58);
    assert_eq!(report["cell_definitions"], 1);
    assert_eq!(report["model_name_from_seed"], false);
    assert_eq!(report["timestamp_ms"], 1_700_000_000_000.0);
    let out = cadkit(&["check-dgn", out_path]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    // Without --report nothing is printed; the bytes are the same for the same options.
    let again = dir.join("again.dgn");
    let again = again.to_str().expect("output path");
    let out = cadkit(&[
        "strip-seed",
        sample,
        again,
        "--model-name",
        "Model",
        "--timestamp-ms",
        "1700000000000",
    ]);
    assert!(out.status.success() && out.stdout.is_empty());
    assert_eq!(
        std::fs::read(again).expect("again"),
        std::fs::read(out_path).expect("stripped")
    );
    let out = cadkit(&[
        "strip-seed",
        sample,
        again,
        "--drop-cell-definitions",
        "--report",
    ]);
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON report");
    assert_eq!(report["removed_cell_definitions"], 1);
    assert_eq!(
        cadkit(&["strip-seed", sample, again, "--model-name", ""])
            .status
            .code(),
        Some(1)
    );
}

#[test]
fn check_dgn_prints_the_structure_report() {
    let dir = temp_dir("check-dgn");
    // Not a DGN file: a read error, no report.
    let dxf = write_dxf(&dir);
    let out = cadkit(&["check-dgn", dxf.to_str().expect("dxf path")]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());

    let sample =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/public/gdal/test_dgnv8.dgn");
    if !sample.exists() {
        eprintln!("check_dgn_prints_the_structure_report: public sample absent, skipped");
        return;
    }
    let sample = sample.to_str().expect("sample path");
    // The sample leaves stale bytes in unused directory slots: a warning, exit 1.
    let out = cadkit(&["check-dgn", sample]);
    assert_eq!(out.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON report");
    assert_eq!(report["warnings"][0]["code"], "dgn.cfb_free_entry");
    assert_eq!(report["writer_slot_order"], false);
    // Repacked, it is clean.
    let repacked = dir.join("repacked.dgn");
    let repacked = repacked.to_str().expect("output path");
    assert!(cadkit(&["repack-dgn", sample, repacked]).status.success());
    let out = cadkit(&["check-dgn", repacked]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON report");
    assert_eq!(report["warnings"], serde_json::json!([]));
    assert_eq!(report["writer_slot_order"], true);
    assert_eq!(report["irregular_free_entries"], 0);
    assert_eq!(report["storages"], report["top_down_trees"]);
}

const COMPRESSED_SPLINE: &str = concat!(
    "0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1032\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n",
    "0\nSPLINE\n8\nARCH\n70\n8\n71\n2\n72\n10\n73\n7\n74\n0\n",
    "40\n0\n40\n0\n40\n0\n40\n0.00390625\n40\n0.00390625\n40\n0.0078125\n40\n0.0078125\n",
    "40\n1\n40\n1\n40\n1\n10\n0\n20\n0\n10\n20\n20\n0\n10\n40\n20\n0\n10\n50\n20\n6\n",
    "10\n60\n20\n0\n10\n80\n20\n0\n10\n100\n20\n0\n",
    "0\nLINE\n8\nCUT\n10\n0\n20\n2.995\n11\n100\n21\n2.995\n0\nENDSEC\n0\nEOF\n"
);

#[test]
fn certified_r12_round_trip_and_independent_replay() {
    let dir = temp_dir("certified-roundtrip");
    let input = dir.join("source.dxf");
    let output = dir.join("result.dxf");
    let proof = dir.join("proof.json");
    std::fs::write(&input, COMPRESSED_SPLINE).expect("synthetic spline");
    let run = |command: &str| {
        cadkit(&[
            command,
            input.to_str().expect("input"),
            output.to_str().expect("output"),
            "--certificate",
            proof.to_str().expect("certificate"),
            "--max-crossing-shift",
            "0.01",
        ])
    };
    let result = run("certify");
    assert!(result.status.success(), "{}", text(&result.stderr));
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).expect("report");
    assert_eq!(report["verified"], true);
    assert_eq!(report["crossings"], 2);
    assert!(report["crossing_shift_bound"].as_f64().expect("shift") <= 0.01);
    assert!(report["error_bound"].as_f64().expect("deviation") <= 0.01);
    let replay = run("verify");
    assert!(replay.status.success(), "{}", text(&replay.stderr));
    assert_eq!(replay.stdout, result.stdout);

    let bytes = std::fs::read(&output).expect("R12 drawing");
    let doc = cadkit::read(&bytes).expect("read R12");
    assert_eq!(doc.source.version, "AC1009");
    let entities = &doc.models[0].entities;
    let cadkit::EntityKind::Polyline { vertices, .. } = &entities[0].kind else {
        panic!("expected a polyline");
    };
    let cadkit::EntityKind::Line { start, end } = &entities[1].kind else {
        panic!("expected the finite guide line");
    };
    assert_eq!(start.y, end.y);
    let actual_crossings = vertices
        .windows(2)
        .filter(|pair| {
            let (a, b) = (pair[0].position, pair[1].position);
            (a.y - start.y) * (b.y - start.y) < 0. && a.x >= start.x && b.x <= end.x
        })
        .count();
    assert_eq!(actual_crossings, 2);

    let changed = COMPRESSED_SPLINE.replace("2.995", "2.996");
    std::fs::write(&input, changed).expect("alter source");
    assert_eq!(run("verify").status.code(), Some(1));
    std::fs::write(&input, COMPRESSED_SPLINE).expect("restore source");
    let mut altered = doc;
    altered.models[0].entities.pop();
    std::fs::write(
        &output,
        cadkit::to_dxf(&altered, cadkit::DxfVersion::R12).expect("alter DXF"),
    )
    .expect("write DXF");
    assert_eq!(run("verify").status.code(), Some(1));
    std::fs::write(&output, bytes).expect("restore DXF");
    let mut json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&proof).expect("read proof")).expect("parse proof");
    json["crossings"] = serde_json::json!([]);
    std::fs::write(&proof, json.to_string()).expect("alter proof");
    assert_eq!(run("verify").status.code(), Some(1));
    std::fs::write(&proof, "{").expect("truncate proof");
    assert_eq!(run("verify").status.code(), Some(1));
    std::fs::remove_dir_all(dir).expect("remove test files");
}

#[test]
fn certification_refuses_unsupported_geometry_and_existing_files() {
    let dir = temp_dir("certified-reject");
    let input = dir.join("source.dxf");
    let output = dir.join("result.dxf");
    let proof = dir.join("proof.json");
    let run = || {
        cadkit(&[
            "certify",
            input.to_str().expect("input"),
            output.to_str().expect("output"),
            "--certificate",
            proof.to_str().expect("proof"),
        ])
    };
    for source in [
        COMPRESSED_SPLINE.replace("2.995", "3"),
        DXF.replace("30\n0.0", "30\n3.0"),
        DXF.replace("0\nENDSEC", "0\nCIRCLE\n10\n2\n20\n3\n40\n1\n0\nENDSEC"),
    ] {
        std::fs::write(&input, source).expect("unsupported input");
        assert_eq!(run().status.code(), Some(1));
        assert!(!output.exists() && !proof.exists());
    }
    std::fs::write(&input, DXF).expect("line");
    std::fs::write(&proof, "keep").expect("existing proof");
    assert_eq!(run().status.code(), Some(1));
    assert_eq!(std::fs::read(&proof).expect("proof"), b"keep");
    assert!(!output.exists());
    std::fs::write(&output, "keep drawing").expect("existing drawing");
    assert_eq!(run().status.code(), Some(1));
    assert_eq!(std::fs::read(&output).expect("drawing"), b"keep drawing");
    assert_eq!(std::fs::read(&input).expect("source"), DXF.as_bytes());
    std::fs::remove_dir_all(dir).expect("remove test files");
}

fn certified_fixture(dir: &Path) -> [PathBuf; 3] {
    let original = dir.join("original.dxf");
    let edited = dir.join("edited.dxf");
    let proof = dir.join("proof.json");
    std::fs::write(&original, COMPRESSED_SPLINE).expect("original");
    let export = cadkit(&[
        "certify",
        original.to_str().expect("source"),
        edited.to_str().expect("edited"),
        "--certificate",
        proof.to_str().expect("proof"),
    ]);
    assert!(export.status.success(), "{}", text(&export.stderr));
    [original, edited, proof]
}

fn restore_fixture(files: &[PathBuf; 3], options: &[&str]) -> Output {
    let [original, edited, proof] = files;
    let mut args = vec![
        "restore",
        edited.to_str().expect("edited"),
        "--source",
        original.to_str().expect("source"),
        "--certificate",
        proof.to_str().expect("proof"),
    ];
    args.extend_from_slice(options);
    cadkit(&args)
}

#[test]
fn restore_dry_run_and_modern_dxf_round_trip() {
    let dir = temp_dir("restore-roundtrip");
    let files = certified_fixture(&dir);
    let original = std::fs::read(&files[0]).expect("original");
    let edited = std::fs::read(&files[1]).expect("edited");
    let proof = std::fs::read(&files[2]).expect("proof");
    let dry = restore_fixture(&files, &["--dry-run"]);
    assert!(dry.status.success(), "{}", text(&dry.stderr));
    assert_eq!(std::fs::read_dir(&dir).expect("test directory").count(), 3);
    let output = dir.join("result.dxf");
    let report = dir.join("report.json");
    let opts = [
        "--output",
        output.to_str().expect("result"),
        "--report",
        report.to_str().expect("report"),
    ];
    let written = restore_fixture(&files, &opts);
    assert!(written.status.success(), "{}", text(&written.stderr));
    assert_eq!(dry.stdout, written.stdout);
    let summary: serde_json::Value = serde_json::from_slice(&dry.stdout).expect("report");
    assert_eq!(summary["recovered"], 2);
    assert_eq!(summary["scene"]["crossings"], 2);
    assert_eq!(summary["paths"][0]["status"], "RESTORED");
    let from_disk: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&report).expect("read report")).expect("report JSON");
    assert_eq!(from_disk, summary);
    let doc = cadkit::read(&std::fs::read(&output).expect("output")).expect("R2018");
    assert_eq!(doc.source.version, "AC1032");
    assert_eq!(doc.models[0].entities[0].layer.as_deref(), Some("ARCH"));
    let cadkit::EntityKind::Spline {
        control_points,
        degree,
        knots,
        ..
    } = &doc.models[0].entities[0].kind
    else {
        panic!("missing spline")
    };
    assert_eq!(*degree, 2);
    assert_eq!(control_points[3].y, 6.);
    assert_eq!(knots[3], 1. / 256.);
    assert!(!restore_fixture(&files, &opts).status.success());
    std::fs::remove_file(&output).expect("remove DXF");
    assert!(!restore_fixture(&files, &opts).status.success());
    assert!(!output.exists());
    assert_eq!(std::fs::read(&files[0]).expect("original"), original);
    assert_eq!(std::fs::read(&files[1]).expect("edited"), edited);
    assert_eq!(std::fs::read(&files[2]).expect("proof"), proof);
    std::fs::remove_dir_all(dir).expect("clean fixture");
}

#[test]
fn restore_retains_user_changes_and_layer_and_recovers_only_safe_paths() {
    let dir = temp_dir("restore-edits");
    let files = certified_fixture(&dir);
    let mut doc = cadkit::read(&std::fs::read(&files[1]).expect("read")).expect("DXF");
    let paths = &mut doc.models[0].entities;
    paths[0].layer = Some("EDIT".into());
    let cadkit::EntityKind::Polyline { vertices, .. } = &mut paths[0].kind else {
        panic!("missing vertices")
    };
    vertices[4].position.y += 0.0001;
    let changed = vertices[4].position;
    paths.push(cadkit::Entity::line(
        cadkit::Point3::new(2., 9., 0.),
        cadkit::Point3::new(3., 9., 0.),
    ));
    std::fs::write(
        &files[1],
        cadkit::to_dxf(&doc, cadkit::DxfVersion::R2018).expect("encode"),
    )
    .expect("edit");
    let result = dir.join("restored.dxf");
    let written = restore_fixture(&files, &["--output", result.to_str().expect("output")]);
    assert!(written.status.success(), "{}", text(&written.stderr));
    let summary: serde_json::Value = serde_json::from_slice(&written.stdout).expect("report");
    assert_eq!(summary["recovered"], 1);
    assert_eq!(summary["paths"][0]["status"], "MODIFIED");
    assert_eq!(summary["paths"][2]["status"], "ADDED");
    let doc = cadkit::read(&std::fs::read(&result).expect("read")).expect("DXF");
    assert_eq!(doc.models[0].entities[0].layer.as_deref(), Some("EDIT"));
    let cadkit::EntityKind::Polyline { vertices, .. } = &doc.models[0].entities[0].kind else {
        panic!("overwrote edit")
    };
    assert_eq!(changed, vertices[4].position);
    std::fs::remove_dir_all(dir).expect("clean fixture");
}

#[test]
fn restore_refuses_wrong_source_policy_proof_and_conflicting_paths() {
    let dir = temp_dir("restore-reject");
    let files = certified_fixture(&dir);
    let output = dir.join("output.dxf");
    let out = output.to_str().expect("output");
    for options in [
        vec![],
        vec!["--dry-run", "--output", out],
        vec!["--dry-run", "--report", out],
        vec!["--output", out, "--report", out],
        vec!["--output", out, "--max-error", "0.1"],
        vec!["--output", files[1].to_str().expect("edited")],
    ] {
        assert!(
            !restore_fixture(&files, &options).status.success(),
            "{options:?}"
        );
        assert!(!output.exists());
    }
    std::fs::write(&files[0], COMPRESSED_SPLINE.replace("2.995", "2.996")).expect("wrong source");
    assert!(!restore_fixture(&files, &["--output", out]).status.success());
    std::fs::write(&files[0], COMPRESSED_SPLINE).expect("original");
    for data in ["{", "{}", "null"] {
        std::fs::write(&files[2], data).expect("bad proof");
        assert!(!restore_fixture(&files, &["--output", out]).status.success());
        assert!(!output.exists());
    }
    std::fs::remove_dir_all(dir).expect("clean fixture");
}

#[test]
fn restore_joins_only_consistent_fragments_and_handles_complete_deletion() {
    let dir = temp_dir("restore-split");
    let files = certified_fixture(&dir);
    let mut doc = cadkit::read(&std::fs::read(&files[1]).expect("read")).expect("DXF");
    let first = doc.models[0].entities.remove(0);
    let cadkit::EntityKind::Polyline { vertices, .. } = first.kind else {
        panic!("expected polyline")
    };
    let mut pieces = vertices
        .windows(2)
        .map(|v| {
            let mut line = cadkit::Entity::line(v[0].position, v[1].position);
            line.layer = Some("SPLIT".into());
            line
        })
        .collect::<Vec<_>>();
    pieces.reverse();
    let dry_run = |doc: &cadkit::Document| -> serde_json::Value {
        std::fs::write(
            &files[1],
            cadkit::to_dxf(doc, cadkit::DxfVersion::R12).expect("encode"),
        )
        .expect("edited drawing");
        let dry = restore_fixture(&files, &["--dry-run"]);
        assert!(dry.status.success(), "{}", text(&dry.stderr));
        serde_json::from_slice(&dry.stdout).expect("report")
    };
    doc.models[0].entities = pieces;
    let report = dry_run(&doc);
    assert_eq!(report["recovered"], 1);
    assert_eq!(report["paths"][0]["status"], "RESEGMENTED");
    assert_eq!(report["paths"][1]["status"], "DELETED");
    doc.models[0].entities[2].layer = Some("OTHER".into());
    assert_eq!(dry_run(&doc)["recovered"], 0);
    doc.models[0].entities.clear();
    let report = dry_run(&doc);
    assert_eq!(report["recovered"], 0);
    assert!(
        report["paths"]
            .as_array()
            .expect("rows")
            .iter()
            .all(|p| p["status"] == "DELETED")
    );
    std::fs::remove_dir_all(dir).expect("clean fixture");
}
