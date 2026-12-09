// Depth-tested edge lines over meshes: one screen-space quad per segment (instanced), a
// constant width in pixels and one pixel of antialiasing, blended premultiplied.
struct Camera { view_projection: mat4x4<f32> }
struct Edges {
    // Linear RGB and unmultiplied alpha.
    color: vec4<f32>,
    // Viewport origin and size in framebuffer pixels.
    viewport: vec4<f32>,
    // x: half width in pixels; y: opacity factor (below 1 for hairlines).
    stroke: vec4<f32>,
}
@group(0) @binding(0) var<uniform> camera: Camera;
@group(0) @binding(1) var<uniform> edges: Edges;

struct Varyings {
    @builtin(position) position: vec4<f32>,
    // End points in framebuffer pixels, the same for every vertex of a segment.
    @location(0) @interpolate(flat) a: vec2<f32>,
    @location(1) @interpolate(flat) b: vec2<f32>,
}

fn to_pixels(clip: vec4<f32>) -> vec2<f32> {
    let ndc = clip.xy / clip.w;
    let v = edges.viewport;
    return vec2<f32>(v.x + (ndc.x * 0.5 + 0.5) * v.z, v.y + (0.5 - ndc.y * 0.5) * v.w);
}

@vertex
fn vs_edge(
    @builtin(vertex_index) index: u32,
    @location(0) start: vec3<f32>,
    @location(1) end: vec3<f32>,
) -> Varyings {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, -1.0),
        vec2<f32>(1.0, -1.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, -1.0),
        vec2<f32>(1.0, 1.0),
    );
    let corner = corners[index];
    var out: Varyings;
    var ca = camera.view_projection * vec4<f32>(start, 1.0);
    var cb = camera.view_projection * vec4<f32>(end, 1.0);
    // Clip at the near plane (z = 0 in Direct3D clip space) before dividing by w; a segment
    // entirely in front of it collapses to a point outside the clip volume.
    if ca.z < 0.0 && cb.z < 0.0 {
        out.position = vec4<f32>(0.0, 0.0, -1.0, 1.0);
        out.a = vec2<f32>(0.0, 0.0);
        out.b = vec2<f32>(0.0, 0.0);
        return out;
    }
    if ca.z < 0.0 {
        ca = mix(ca, cb, ca.z / (ca.z - cb.z));
        ca.z = max(ca.z, 0.0);
    } else if cb.z < 0.0 {
        cb = mix(cb, ca, cb.z / (cb.z - ca.z));
        cb.z = max(cb.z, 0.0);
    }
    let a = to_pixels(ca);
    let b = to_pixels(cb);
    let d = b - a;
    let len = length(d);
    var dir = vec2<f32>(1.0, 0.0);
    if len > 1e-6 {
        dir = d / len;
    }
    let n = vec2<f32>(-dir.y, dir.x);
    // Half width, antialiasing and half a pixel of slack.
    let reach = edges.stroke.x + 1.0;
    var p = a - dir * reach;
    var clip = ca;
    if corner.x > 0.5 {
        p = b + dir * reach;
        clip = cb;
    }
    p = p + n * (corner.y * reach);
    let v = edges.viewport;
    let ndc = vec2<f32>((p.x - v.x) / v.z * 2.0 - 1.0, 1.0 - (p.y - v.y) / v.w * 2.0);
    // Every corner keeps the depth of its end point, so the depth along the quad is the depth
    // of the segment and the surfaces under it (drawn with a depth bias) do not hide it.
    out.position = vec4<f32>(ndc * clip.w, clip.z, clip.w);
    out.a = a;
    out.b = b;
    return out;
}

// Coverage of a pixel by the segment with square caps of half the width.
fn coverage(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let half_width = edges.stroke.x;
    let d = b - a;
    let len = length(d);
    var dir = vec2<f32>(1.0, 0.0);
    if len > 1e-6 {
        dir = d / len;
    }
    let rel = p - a;
    let along = dot(rel, dir);
    let across = abs(rel.x * dir.y - rel.y * dir.x);
    return clamp(half_width + 0.5 - across, 0.0, 1.0)
        * clamp(along + half_width + 0.5, 0.0, 1.0)
        * clamp(len + half_width + 0.5 - along, 0.0, 1.0);
}

@fragment
fn fs_edge(in: Varyings) -> @location(0) vec4<f32> {
    let alpha = edges.color.a * edges.stroke.y * coverage(in.position.xy, in.a, in.b);
    if alpha <= 0.0 {
        discard;
    }
    return vec4<f32>(edges.color.rgb * alpha, alpha);
}

// For color formats that cannot blend: pixels at least half covered, opaque.
@fragment
fn fs_edge_opaque(in: Varyings) -> @location(0) vec4<f32> {
    if coverage(in.position.xy, in.a, in.b) < 0.5 {
        discard;
    }
    return vec4<f32>(edges.color.rgb, 1.0);
}
