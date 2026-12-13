# cadkit-cli

The `cadkit` command-line tool: inspect and convert DWG, DGN, DXF and CityGML files to JSON,
SVG, DXF, seed-based DGN V8 and CityGML 2.0.

## Install

- Linux and macOS: `curl -fsSL https://cadkit.org/install.sh | sh`
- Windows (PowerShell): `irm https://cadkit.org/install.ps1 | iex`
- Prebuilt binaries for Windows, macOS and Linux: [GitHub Releases](https://github.com/TNYCL/cadkit/releases)
- `cargo binstall cadkit-cli` (downloads the prebuilt binary)
- `cargo install cadkit-cli` (builds from source)

## Usage

```sh
cadkit inspect plan.dxf --json
cadkit info plan.dxf --json
cadkit blocks plan.dxf --json
cadkit layers plan.dxf
cadkit convert plan.dxf plan.svg --width 1200
cadkit convert plan.dxf plan.json --pretty
cadkit certify source.dxf rounded.dxf --certificate proof.json --max-crossing-shift 0.01
cadkit verify source.dxf rounded.dxf --certificate proof.json --max-crossing-shift 0.01
cadkit restore edited.dxf --source source.dxf --certificate proof.json --max-crossing-shift 0.01 --dry-run
cadkit restore edited.dxf --source source.dxf --certificate proof.json --max-crossing-shift 0.01 \
    --output restored.dxf --report decisions.json
cadkit convert plan.dxf plan.dgn --seed blank.dgn
cadkit convert surfaces.dxf model.gml --crs "YOUR_EXPLICIT_CRS" --lod 1
cadkit validate-gml model.gml
cadkit check-dgn plan.dgn
cadkit strip-seed template.dgn blank.dgn --report
cadkit convert plan.dxf - --to dxf --dxf-version r2000 --output-codepage DOS857 > legacy.dxf
cadkit convert - plan.svg --explode-inserts --units meter --layer WALLS < plan.dxf
cadkit completions bash > cadkit.bash
```

`certify` creates new R12 DXF and JSON files after re-reading and checking their bytes.
Use a DWG or DXF with one populated model, no reader warnings, no block geometry and
only planar XY lines, straight zero-width polylines or open clamped degree 1–3 splines
with explicit controls. It rejects unresolved contacts, including overlaps and tangencies.
`verify` checks the ordered paths against the source and the supplied precision policy.
Both commands print a JSON summary and exit 1 on failed certification.

Use the same options on both commands. `--max-error` and `--grid` default to 0.01 drawing
units. `--refinements` defaults to 3 additional decimal places. Every path, including a
line, may move within the bound. `--max-crossing-shift` adds an independent displacement
limit for every crossing. Without it, only crossing incidence, sign and order are required.
**The JSON file contains the source coordinates.** The proof covers decoded geometry only.
See [proof rules and limits](https://github.com/TNYCL/cadkit/blob/main/crates/cadkit-certified/README.md).

`restore` takes a straight-edge edited DXF in the original units, the independent
original and the certificate with the same precision options. It checks whole-path
matches and verifies proposed replacements against the edited scene. Both modes
read back the proposed R2018 DXF and print JSON. `--dry-run` creates no files.
`--output` and the optional `--report` require new paths. Check `recovered`,
`conflicts` and the path decisions even on exit 0. A null `scene` means no
replacement was made and the scene could not be certified.
See [matching rules and limits](https://github.com/TNYCL/cadkit/blob/main/crates/cadkit-restore/README.md).

`check-dgn` prints the structural report of a DGN V8 file (`cadkit_dgn::check_structure`)
as JSON and exits 1 when it holds warnings; it reports the container and pages, not
acceptance by another application.

`strip-seed` writes a copy of a DGN V8 seed without its model's graphic records, by default
without its control records and raster attachments, and with minimal property sets (no
author, company or thumbnail); levels, fonts, colour table, tag sets, views and cell
definitions stay byte for byte. Options: `--keep-controls`, `--keep-raster-template`,
`--drop-cell-definitions`, `--model-name NAME`, `--timestamp-ms MS`, `--application NAME`.
`--report` prints what was removed and what remains (named levels, tag sets, cell
definitions, model name and description, undecoded streams) as JSON. It refuses to
overwrite its input (the same path, a symbolic link to it or, on Unix, a hard link). The
result is not anonymous: review the names that remain before handing it on.

`cadkit --help` lists every command and option. `info`, `layers`, `blocks`, and `inspect`
support `--json`; `dump --json` writes the neutral document. Use `-` for stdin/stdout;
stdout conversion requires `--to json|svg|dxf|dgn|gml`. Redirect binary output. Input
limits also apply to stdin. CLI diagnostics sanitize file-controlled terminal characters;
converted bytes written to a pipe retain their exact encoding.

`dump` and `convert` support `--units`, `--explode-inserts`, `--layer`, and `--kind`.
Units convert first, then block references expand, then filters apply. Layer names and
entity kind names match exactly. Groups containing matching children remain as containers;
use `--explode-inserts` before filtering block contents. Native GML-to-GML preservation
rejects these geometry transforms to avoid silently discarding semantic XML.
`--codepage` controls input decoding; `--output-codepage` is restricted to DXF output.
Completions are available for `bash`, `zsh`, `fish`, and `powershell` without extra Cargo
dependencies; source/register the generated script using your shell's normal mechanism.

"DWG", "DGN" and "DXF" name file formats only; cadkit is not affiliated with or certified by
any CAD vendor. Sources of format knowledge are listed in
[docs/PROVENANCE.md](https://github.com/TNYCL/cadkit/blob/main/docs/PROVENANCE.md).

## License

Copyright 2026 TNYCL ([tnycl.com](https://tnycl.com)). Licensed under either of
[Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
