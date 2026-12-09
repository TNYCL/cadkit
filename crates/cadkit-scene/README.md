# cadkit-scene

GPU-independent scene data for CAD application viewers and editors, part of the
[cadkit CAD engine](https://github.com/TNYCL/cadkit). It depends on `cadkit-geom` and is
WASM-compatible; it does not create a GPU device or open a window.

- `Plan2d`: a persistent store of 2D lines, polylines, arcs and circles (`cadkit-geom` curves)
  split into fixed-size chunks. Each chunk is encoded once into compact GPU instances in f32
  coordinates relative to its center; every frame checks the f32 representation error
  against a screen-space budget and returns chunks that exceed it, curves the GPU does not
  represent and objects without bounds to the caller's CPU path. Selection and preview
  overlays are cut out of the GPU ranges. Each frame looks only at the chunks whose cells
  can reach the canvas, so its cost follows what is on screen, not the size of the drawing.
  A `GroupStyle` per frame places a group by a rotation, uniform scale and translation and
  can give it one color, without re-encoding; other transforms go to the CPU path.
- `Mesh3d` / `MeshScene`: triangle meshes in f64 world coordinates, with
  `relative_positions` for an error-checked f64 to f32 conversion against a scene origin.
  A mesh can carry edge segments (`Mesh3d::with_edges`), such as the outline and crease
  edges of its source geometry, for renderers that draw lines over the faces.

The crate decides how to draw, not what the geometry means: the caller maps its objects to
`ObjectId`s, chooses colors and stroke widths, tracks changes and calls `upsert` / `remove`.
[`cadkit-gpu`](https://crates.io/crates/cadkit-gpu) draws the result with `wgpu`.

```rust
use cadkit_geom::{Curve, LineSegment, Point2};
use cadkit_scene::{GroupId, ObjectId, Plan2d, Plan2dOptions, PlanItem, PlanView};
use std::collections::BTreeSet;

let mut plan = Plan2d::new(Plan2dOptions::new());
let wall = Curve::Line(LineSegment { start: Point2::new(0., 0.), end: Point2::new(5., 0.) });
plan.upsert(ObjectId(1), PlanItem::new(GroupId(0), vec![wall], [40, 40, 40, 255], 1.5));

let view = PlanView::new(Point2::new(2.5, 0.), 100., [800., 600.], 800.);
plan.prepare(&view, |_| true);
let frame = plan.frame(&view, |_| true, &BTreeSet::new(), true);
assert_eq!(frame.draws.len(), 1);
```

## From a drawing document

Enable the optional `document` feature for `cadkit_scene::document::plan_document` and
`DocumentPlanOptions`. This bridge adds `cadkit-core` and turns one document model into
plan items: it expands blocks and arrays, projects onto XY, resolves colors/lineweights
and groups items by layer. Curves that do not stay circular are flattened to polylines.

Inspect `DocumentPlanReport`: it counts flattened curves, dashes drawn solid, skipped
entity kinds and traversal truncation. Text, hatches/fills, points, images and viewports
are not drawn by this bridge.

For renderers that draw a whole model at once, the same feature builds flat buffers
(`cadkit_scene::buffers` documents the memory layout):

- `document::surface_mesh` returns a `SurfaceMesh`: polygons with holes, faces, mesh faces,
  solid straight-edged hatches and, optionally, closed planar polylines (`PolylineSurfaces`)
  triangulated by ear clipping, with f32 positions relative to an f64 origin, per-vertex
  normals and colors, triangles grouped by layer, an item table that leads every triangle
  back to its entity's walk path, face outlines and wires as segments, and
  `SurfaceMesh::pick` for ray picking with hidden layers. Faces with the same rings are
  drawn once (the more deeply nested one wins).
- `document::line_buffer` returns a `LineBuffer`: every curve as 2D or 3D segments with the
  same origin, colors, layer ranges and item table, for canvas renderers.

Both stop at triangle, segment and work budgets and say so in their reports.
`cadkit_scene::triangulate` is the standalone polygon triangulation they use.

A frame's CPU handoff must be drawn by the host. `PlanItem::force_cpu` explicitly keeps an
item on that path; selection/preview cut-outs and precision failures also need host handling.
The [render_png example](https://github.com/TNYCL/cadkit/blob/main/crates/cadkit-gpu/examples/render_png.rs)
shows the document bridge with `cadkit-gpu`.

Licensed under MIT or Apache-2.0, at your option.
