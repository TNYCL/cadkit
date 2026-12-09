//! Lit, depth-tested rendering of [`MeshScene`]s with an orbit camera, and optional edge
//! lines drawn over the faces.

use cadkit_scene::{Mesh3d, MeshBudget, MeshScene, SceneError, relative_positions};
use wgpu::util::DeviceExt;

use crate::{GpuError, check, linear, scopes};

/// Position (3 x f32) and linear color (4 x f32).
const VERTEX_BYTES: usize = 28;
/// Two end points (2 x 3 x f32) per edge instance.
const EDGE_BYTES: usize = 24;
/// Edge color, viewport and stroke (3 x vec4<f32>).
const EDGE_UNIFORM_BYTES: usize = 48;
/// Depth bias of the faces while edges are drawn over them, in units of the depth format and
/// of the depth slope per pixel. The edges keep the exact depth of their segment and pass a
/// `LessEqual` test against the faces they lie on, without letting edges that lie
/// measurably behind a face through.
const EDGE_FACE_BIAS: wgpu::DepthBiasState = wgpu::DepthBiasState {
    constant: 2,
    slope_scale: 1.5,
    clamp: 0.,
};
/// Upper bounds of [`mesh_budget`], protecting integrated GPU memory: 224 MB of vertices
/// and 192 MB of indices.
const MAX_SCENE_VERTICES: usize = 8_000_000;
const MAX_SCENE_TRIANGLES: usize = 16_000_000;

/// A perspective camera orbiting `target`, with +Z up.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct OrbitCamera {
    /// Point looked at, in model units.
    pub target: [f64; 3],
    /// Azimuth of the eye around +Z, radians counter-clockwise from +X.
    pub yaw: f64,
    /// Elevation of the eye, radians; must stay inside (-pi/2, pi/2).
    pub pitch: f64,
    /// Eye distance from the target, in model units.
    pub distance: f64,
    /// Vertical field of view, radians, within (0.01, 3).
    pub vertical_fov: f64,
}

impl OrbitCamera {
    /// A camera at `distance` from `target`, looking from azimuth `yaw` and elevation `pitch`.
    pub fn new(target: [f64; 3], yaw: f64, pitch: f64, distance: f64, vertical_fov: f64) -> Self {
        Self {
            target,
            yaw,
            pitch,
            distance,
            vertical_fov,
        }
    }

    /// Column-major view-projection matrix (Direct3D clip depth 0..1) relative to the target.
    pub fn matrix(&self, aspect: f32) -> Result<[f32; 16], GpuError> {
        self.matrix_relative(aspect, self.target, 1e-4)
    }

    /// View-projection matrix for vertices given relative to `origin`; the target offset is
    /// subtracted in f64 and must convert to f32 within `max_coordinate_error`.
    pub fn matrix_relative(
        &self,
        aspect: f32,
        origin: [f64; 3],
        max_coordinate_error: f64,
    ) -> Result<[f32; 16], GpuError> {
        if !self.yaw.is_finite()
            || !self.target.iter().all(|v| v.is_finite())
            || !self.pitch.is_finite()
            || !self.distance.is_finite()
            || self.distance <= 0.
            || !self.vertical_fov.is_finite()
            || self.vertical_fov <= 0.01
            || self.vertical_fov >= 3.
            || !aspect.is_finite()
            || aspect <= 0.
            || self.pitch.abs() >= std::f64::consts::FRAC_PI_2 - 1e-4
        {
            return Err(GpuError::InvalidCamera);
        }
        let radius = self.distance as f32;
        if !radius.is_finite() || !(1e-5..=1e12).contains(&radius) {
            return Err(GpuError::CameraRange);
        }
        let target = camera_offset(self.target, origin, max_coordinate_error)?;
        let target = glam::Vec3::from_array(target);
        let eye = glam::Vec3::new(
            (self.yaw.cos() * self.pitch.cos()) as f32,
            (self.yaw.sin() * self.pitch.cos()) as f32,
            self.pitch.sin() as f32,
        ) * radius;
        let view = glam::camera::rh::view::look_at_mat4(eye, glam::Vec3::ZERO, glam::Vec3::Z)
            * glam::Mat4::from_translation(-target);
        let projection = glam::camera::rh::proj::directx::perspective(
            self.vertical_fov as f32,
            aspect,
            (radius * 0.001).max(1e-6),
            radius * 100.,
        );
        Ok((projection * view).to_cols_array())
    }
}

fn camera_offset(target: [f64; 3], origin: [f64; 3], max_error: f64) -> Result<[f32; 3], GpuError> {
    if !max_error.is_finite() || max_error <= 0. {
        return Err(GpuError::CameraRange);
    }
    let mut local = [0f32; 3];
    for ((slot, coordinate), start) in local.iter_mut().zip(target).zip(origin) {
        let delta = coordinate - start;
        let virtual_start = coordinate - delta;
        let virtual_coordinate = delta + virtual_start;
        let subtraction_error = (coordinate - virtual_coordinate) + (virtual_start - start);
        let encoded = delta as f32;
        let error = (subtraction_error.abs() + (delta - f64::from(encoded)).abs()).next_up();
        // Even an exactly represented large offset can swallow small geometry in the matrix
        // product.
        let max_offset = max_error / f64::from(f32::EPSILON) * 0.5;
        if !delta.is_finite()
            || !encoded.is_finite()
            || !error.is_finite()
            || error > max_error
            || delta.abs() > max_offset
        {
            return Err(GpuError::CameraRange);
        }
        *slot = encoded;
    }
    Ok(local)
}

/// Scene budget derived from the device: one vertex and one index buffer must fit
/// `max_buffer_size`, capped at 8M vertices and 16M triangles and never below
/// [`MeshBudget::default`].
pub fn mesh_budget(device: &wgpu::Device) -> MeshBudget {
    let limit = usize::try_from(device.limits().max_buffer_size).unwrap_or(usize::MAX);
    let default = MeshBudget::default();
    MeshBudget::new(
        (limit / VERTEX_BYTES)
            .min(MAX_SCENE_VERTICES)
            .max(default.max_vertices),
        (limit / (3 * std::mem::size_of::<u32>()))
            .min(MAX_SCENE_TRIANGLES)
            .max(default.max_triangles),
    )
}

/// How [`Mesh3d::edges`] are drawn: one color and a constant width on screen.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct EdgeStyle {
    /// Unmultiplied sRGBA color.
    pub color: [u8; 4],
    /// Width in logical pixels; a line thinner than one physical pixel is drawn one pixel
    /// wide with its opacity scaled by its width. Zero hides the edges.
    pub width: f32,
    /// Physical pixels per logical pixel (the display scale factor).
    pub pixels_per_point: f32,
}

impl EdgeStyle {
    /// Edges of `color` and `width` logical pixels at a scale factor of 1.
    pub const fn new(color: [u8; 4], width: f32) -> Self {
        Self {
            color,
            width,
            pixels_per_point: 1.,
        }
    }

    /// No edges: the faces are drawn exactly as in a scene without edges.
    pub const fn hidden() -> Self {
        Self::new([0, 0, 0, 255], 0.)
    }

    /// Sets [`Self::pixels_per_point`].
    #[must_use]
    pub const fn with_pixels_per_point(mut self, pixels_per_point: f32) -> Self {
        self.pixels_per_point = pixels_per_point;
        self
    }

    /// Whether edges in this style cover any pixel: the width and the scale factor are
    /// positive and finite and the color is not fully transparent.
    pub fn is_visible(&self) -> bool {
        self.width.is_finite()
            && self.width > 0.
            && self.pixels_per_point.is_finite()
            && self.pixels_per_point > 0.
            && (self.width * self.pixels_per_point).is_finite()
            && self.color[3] > 0
    }

    /// Shader uniform for edges in `viewport` (`[x, y, width, height]`, framebuffer pixels).
    fn uniform(&self, viewport: [f32; 4]) -> Vec<u8> {
        let (half_width, opacity) = if !self.is_visible() {
            (0., 0.)
        } else {
            let width = self.width * self.pixels_per_point;
            // Thinner than a pixel: one pixel wide and fainter, like PlanRenderer hairlines.
            if width < 1. {
                (0.5, width)
            } else {
                (width * 0.5, 1.)
            }
        };
        let [r, g, b, a] = self.color;
        let color = [
            linear(r) as f32,
            linear(g) as f32,
            linear(b) as f32,
            f32::from(a) / 255.,
        ];
        color
            .into_iter()
            .chain(viewport)
            .chain([half_width, opacity, 0., 0.])
            .flat_map(f32::to_le_bytes)
            .collect()
    }
}

impl Default for EdgeStyle {
    /// Opaque black, one logical pixel wide.
    fn default() -> Self {
        Self::new([0, 0, 0, 255], 1.)
    }
}

/// Pipelines for [`MeshScene`]s: `Depth32Float` depth, single-sampled, opaque faces, and
/// antialiased edge lines blended over them.
pub struct MeshRenderer {
    pipeline: wgpu::RenderPipeline,
    /// The faces with [`EDGE_FACE_BIAS`], used while edges are drawn.
    biased: wgpu::RenderPipeline,
    edges: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    edge_layout: wgpu::BindGroupLayout,
}

/// GPU buffers of a prepared scene.
pub struct PreparedMeshes {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    camera: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    index_count: u32,
    edges: Option<PreparedEdges>,
    edge_style: EdgeStyle,
    edge_viewport: Option<[f32; 4]>,
    source: Vec<Mesh3d>,
    revision: u64,
    origin: [f64; 3],
}

/// Edge instances of a prepared scene and their style uniform.
struct PreparedEdges {
    segments: wgpu::Buffer,
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    count: u32,
}

impl MeshRenderer {
    /// Creates the pipelines for color targets of `format`. Edges are blended when `format`
    /// is blendable on `device`; otherwise pixels they cover at least half are painted
    /// opaque.
    pub async fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Result<Self, GpuError> {
        let (validation, allocation) = scopes(device);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("cadkit mesh shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("mesh.wgsl").into()),
        });
        let edge_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("cadkit mesh edge shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("edge.wgsl").into()),
        });
        let camera_entry = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cadkit mesh camera"),
            entries: &[camera_entry],
        });
        let edge_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cadkit mesh edges"),
            entries: &[
                camera_entry,
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(EDGE_UNIFORM_BYTES as u64),
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("cadkit mesh pipeline"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let faces = |label, bias| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: VERTEX_BYTES as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4],
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias,
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipeline = faces("cadkit mesh", wgpu::DepthBiasState::default());
        let biased = faces("cadkit mesh under edges", EDGE_FACE_BIAS);
        let blendable = format
            .guaranteed_format_features(device.features())
            .flags
            .contains(wgpu::TextureFormatFeatureFlags::BLENDABLE);
        let edge_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("cadkit mesh edge pipeline"),
            bind_group_layouts: &[Some(&edge_layout)],
            immediate_size: 0,
        });
        let edges = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("cadkit mesh edges"),
            layout: Some(&edge_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &edge_shader,
                entry_point: Some("vs_edge"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: EDGE_BYTES as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3],
                })],
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &edge_shader,
                entry_point: Some(if blendable {
                    "fs_edge"
                } else {
                    "fs_edge_opaque"
                }),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: blendable.then_some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        check(validation, allocation).await?;
        Ok(Self {
            pipeline,
            biased,
            edges,
            layout,
            edge_layout,
        })
    }

    /// Uploads a complete `scene` with vertices relative to the camera target.
    pub async fn prepare(
        &self,
        device: &wgpu::Device,
        scene: &MeshScene,
        camera: OrbitCamera,
        aspect: f32,
        max_coordinate_error: f64,
    ) -> Result<PreparedMeshes, GpuError> {
        self.prepare_scene(device, scene, camera, aspect, max_coordinate_error, false)
            .await
    }

    /// Like [`Self::prepare`], but also accepts a scene marked incomplete (an interactive
    /// preview that reports its missing objects elsewhere).
    pub async fn prepare_preview(
        &self,
        device: &wgpu::Device,
        scene: &MeshScene,
        camera: OrbitCamera,
        aspect: f32,
        max_coordinate_error: f64,
    ) -> Result<PreparedMeshes, GpuError> {
        self.prepare_scene(device, scene, camera, aspect, max_coordinate_error, true)
            .await
    }

    async fn prepare_scene(
        &self,
        device: &wgpu::Device,
        scene: &MeshScene,
        camera: OrbitCamera,
        aspect: f32,
        max_coordinate_error: f64,
        allow_partial: bool,
    ) -> Result<PreparedMeshes, GpuError> {
        if !allow_partial && !scene.complete {
            return Err(GpuError::IncompleteScene);
        }
        let matrix = camera.matrix(aspect)?;
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        let mut segments = Vec::new();
        let mut vertex_count = 0u32;
        for mesh in &scene.meshes {
            let (encoded_vertices, encoded_indices) =
                encode_mesh(mesh, camera.target, max_coordinate_error, vertex_count)?;
            segments.extend(encode_edges(mesh, camera.target, max_coordinate_error)?);
            vertex_count = u32::try_from(mesh.positions.len())
                .ok()
                .and_then(|n| vertex_count.checked_add(n))
                .ok_or(GpuError::BufferLimit)?;
            vertices.extend(encoded_vertices);
            indices.extend(encoded_indices);
        }
        if vertices.is_empty() || indices.is_empty() {
            return Err(GpuError::EmptyScene);
        }
        let index_bytes: Vec<u8> = indices.iter().flat_map(|i| i.to_le_bytes()).collect();
        let limit = device.limits().max_buffer_size;
        if vertices.len() as u64 > limit
            || index_bytes.len() as u64 > limit
            || segments.len() as u64 > limit
        {
            return Err(GpuError::BufferLimit);
        }
        let index_count = u32::try_from(indices.len()).map_err(|_| GpuError::BufferLimit)?;
        let edge_count =
            u32::try_from(segments.len() / EDGE_BYTES).map_err(|_| GpuError::BufferLimit)?;
        let (validation, allocation) = scopes(device);
        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("cadkit mesh vertices"),
            contents: &vertices,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });
        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("cadkit mesh indices"),
            contents: &index_bytes,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        });
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("cadkit mesh camera"),
            contents: &matrix_bytes(&matrix),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cadkit mesh camera"),
            layout: &self.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let edge_style = EdgeStyle::default();
        let edges = (edge_count > 0).then(|| {
            let segments = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("cadkit mesh edges"),
                contents: &segments,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            });
            let style = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("cadkit mesh edge style"),
                contents: &edge_style.uniform([0., 0., 1., 1.]),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("cadkit mesh edges"),
                layout: &self.edge_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: style.as_entire_binding(),
                    },
                ],
            });
            PreparedEdges {
                segments,
                uniform: style,
                bind_group,
                count: edge_count,
            }
        });
        check(validation, allocation).await?;
        Ok(PreparedMeshes {
            vertices: vertex_buffer,
            indices: index_buffer,
            camera: uniform,
            bind_group,
            index_count,
            edges,
            edge_style,
            edge_viewport: None,
            source: scene.meshes.clone(),
            revision: scene.revision,
            origin: camera.target,
        })
    }

    /// Records the draw of `prepared`. Its edges are drawn after the faces in the same pass
    /// when it has any, its [`EdgeStyle`] is visible and
    /// [`PreparedMeshes::set_edge_viewport`] was given the viewport of this pass; otherwise
    /// only the faces are drawn, exactly as in a scene without edges.
    pub fn paint(&self, pass: &mut wgpu::RenderPass<'_>, prepared: &PreparedMeshes) {
        self.record(pass, prepared, prepared.edge_viewport.is_some());
    }

    /// Records the faces and, when `viewport_set` and the style is visible, the edges.
    pub(crate) fn record(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        prepared: &PreparedMeshes,
        viewport_set: bool,
    ) {
        let edges = prepared
            .edges
            .as_ref()
            .filter(|_| viewport_set && prepared.edge_style.is_visible());
        pass.set_pipeline(if edges.is_some() {
            &self.biased
        } else {
            &self.pipeline
        });
        pass.set_bind_group(0, &prepared.bind_group, &[]);
        pass.set_vertex_buffer(0, prepared.vertices.slice(..));
        pass.set_index_buffer(prepared.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..prepared.index_count, 0, 0..1);
        if let Some(edges) = edges {
            pass.set_pipeline(&self.edges);
            pass.set_bind_group(0, &edges.bind_group, &[]);
            pass.set_vertex_buffer(0, edges.segments.slice(..));
            pass.draw(0..6, 0..edges.count);
        }
    }
}

impl PreparedMeshes {
    /// [`MeshScene::revision`] of the uploaded meshes.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Scene origin the vertices are relative to: the camera target at preparation.
    pub fn origin(&self) -> [f64; 3] {
        self.origin
    }

    /// Number of edge segments uploaded with the meshes.
    pub fn edge_count(&self) -> u32 {
        self.edges.as_ref().map_or(0, |edges| edges.count)
    }

    /// The style the edges are drawn in; [`EdgeStyle::default`] after preparation.
    pub fn edge_style(&self) -> EdgeStyle {
        self.edge_style
    }

    /// Sets the edge color and width for the frames submitted after this call. A hidden
    /// style ([`EdgeStyle::hidden`]) draws the faces exactly as a scene without edges.
    pub fn set_edge_style(&mut self, queue: &wgpu::Queue, style: EdgeStyle) {
        self.edge_style = style;
        self.write_edge_uniform(queue, self.edge_viewport.unwrap_or([0., 0., 1., 1.]));
    }

    /// Sets the viewport `[x, y, width, height]` in framebuffer pixels of the pass that
    /// [`MeshRenderer::paint`] records into; edges are sized and placed against it. A size
    /// that is not positive and finite clears it, and `paint` then draws no edges.
    /// [`crate::render_texture_cached`] and [`crate::submit_texture_cached`] use their
    /// texture size instead and overwrite the GPU copy, so set it again before the next
    /// `paint` into another target.
    pub fn set_edge_viewport(&mut self, queue: &wgpu::Queue, viewport: [f32; 4]) {
        let [x, y, width, height] = viewport;
        self.edge_viewport = (x.is_finite()
            && y.is_finite()
            && width.is_finite()
            && height.is_finite()
            && width > 0.
            && height > 0.)
            .then_some(viewport);
        if let Some(viewport) = self.edge_viewport {
            self.write_edge_uniform(queue, viewport);
        }
    }

    /// Writes the style uniform for `viewport`; nothing when the scene has no edges.
    pub(crate) fn write_edge_uniform(&self, queue: &wgpu::Queue, viewport: [f32; 4]) {
        if let Some(edges) = &self.edges {
            queue.write_buffer(&edges.uniform, 0, &self.edge_style.uniform(viewport));
        }
    }

    /// Rewrites only the meshes that changed when `scene` has the same mesh ids and sizes
    /// (vertex, triangle and edge counts) in the same order; returns `false` (nothing
    /// written) otherwise. Every change is encoded before any buffer is touched.
    pub fn update_meshes(
        &mut self,
        queue: &wgpu::Queue,
        scene: &MeshScene,
        max_error: f64,
    ) -> Result<bool, GpuError> {
        if self.source.len() != scene.meshes.len()
            || self.source.iter().zip(&scene.meshes).any(|(old, new)| {
                old.id != new.id
                    || old.positions.len() != new.positions.len()
                    || old.triangles.len() != new.triangles.len()
                    || old.edges.len() != new.edges.len()
            })
        {
            return Ok(false);
        }
        let mut updates = Vec::new();
        let mut vertex_offset = 0usize;
        let mut index_offset = 0usize;
        let mut edge_offset = 0usize;
        for (index, (old, new)) in self.source.iter().zip(&scene.meshes).enumerate() {
            if old != new {
                let base = u32::try_from(vertex_offset).map_err(|_| GpuError::BufferLimit)?;
                let (vertices, indices) = encode_mesh(new, self.origin, max_error, base)?;
                let segments = encode_edges(new, self.origin, max_error)?;
                updates.push((
                    index,
                    [vertex_offset, index_offset, edge_offset],
                    vertices,
                    indices,
                    segments,
                ));
            }
            vertex_offset += new.positions.len();
            index_offset += new.triangles.len() * 3;
            edge_offset += new.edges.len();
        }
        for (index, [vertex_offset, index_offset, edge_offset], vertices, indices, segments) in
            updates
        {
            if !vertices.is_empty() {
                queue.write_buffer(
                    &self.vertices,
                    (vertex_offset * VERTEX_BYTES) as u64,
                    &vertices,
                );
            }
            if !indices.is_empty() {
                let bytes: Vec<u8> = indices.iter().flat_map(|i| i.to_le_bytes()).collect();
                queue.write_buffer(
                    &self.indices,
                    (index_offset * std::mem::size_of::<u32>()) as u64,
                    &bytes,
                );
            }
            if let Some(edges) = &self.edges
                && !segments.is_empty()
            {
                queue.write_buffer(
                    &edges.segments,
                    (edge_offset * EDGE_BYTES) as u64,
                    &segments,
                );
            }
            if let (Some(slot), Some(mesh)) = (self.source.get_mut(index), scene.meshes.get(index))
            {
                slot.clone_from(mesh);
            }
        }
        self.revision = scene.revision;
        Ok(true)
    }

    /// Writes a new camera matrix for vertices relative to [`Self::origin`].
    pub fn update_camera(
        &self,
        queue: &wgpu::Queue,
        camera: OrbitCamera,
        aspect: f32,
        max_coordinate_error: f64,
    ) -> Result<(), GpuError> {
        let matrix = camera.matrix_relative(aspect, self.origin, max_coordinate_error)?;
        queue.write_buffer(&self.camera, 0, &matrix_bytes(&matrix));
        Ok(())
    }

    /// Whether `camera` can still be drawn against [`Self::origin`] within the error budget;
    /// otherwise prepare the scene again.
    pub fn can_reuse_origin(&self, camera: OrbitCamera, max_coordinate_error: f64) -> bool {
        camera_offset(camera.target, self.origin, max_coordinate_error).is_ok()
    }
}

fn matrix_bytes(matrix: &[f32; 16]) -> Vec<u8> {
    matrix.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Instance bytes of the edges of one mesh: both end points relative to `origin`. A
/// precision failure names the end point after the mesh positions, so `vertex` is
/// `positions.len() + 2 * edge + end`.
fn encode_edges(mesh: &Mesh3d, origin: [f64; 3], max_error: f64) -> Result<Vec<u8>, GpuError> {
    if mesh.edges.is_empty() {
        return Ok(Vec::new());
    }
    let ends: Vec<[f64; 3]> = mesh.edges.iter().flatten().copied().collect();
    let local = relative_positions(&ends, origin, max_error).map_err(|source| {
        let source = match source {
            SceneError::Precision { vertex } => SceneError::Precision {
                vertex: mesh.positions.len().saturating_add(vertex),
            },
            other => other,
        };
        GpuError::Precision {
            mesh: mesh.id,
            source,
        }
    })?;
    Ok(local
        .iter()
        .flatten()
        .flat_map(|value| value.to_le_bytes())
        .collect())
}

/// Vertex bytes and global indices of one mesh.
fn encode_mesh(
    mesh: &Mesh3d,
    origin: [f64; 3],
    max_error: f64,
    base: u32,
) -> Result<(Vec<u8>, Vec<u32>), GpuError> {
    if mesh.color[3] != 255 {
        return Err(GpuError::Translucent(mesh.id));
    }
    let positions = relative_positions(&mesh.positions, origin, max_error).map_err(|source| {
        GpuError::Precision {
            mesh: mesh.id,
            source,
        }
    })?;
    // Colors are sRGB; lighting is computed in linear space (in f32, as uploaded).
    let color = mesh.color.map(|value| {
        let value = f32::from(value) / 255.;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    });
    let mut vertices = Vec::with_capacity(positions.len() * VERTEX_BYTES);
    for position in positions {
        for value in position.into_iter().chain(color) {
            vertices.extend_from_slice(&value.to_le_bytes());
        }
    }
    let mut indices = Vec::with_capacity(mesh.triangles.len() * 3);
    for triangle in &mesh.triangles {
        for index in triangle {
            if *index as usize >= mesh.positions.len() {
                return Err(GpuError::InvalidTriangle(mesh.id));
            }
            indices.push(base.checked_add(*index).ok_or(GpuError::BufferLimit)?);
        }
    }
    Ok((vertices, indices))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use cadkit_scene::{GroupId, ObjectId};

    use super::*;

    fn floats(bytes: &[u8]) -> Vec<f32> {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect()
    }

    #[test]
    fn edge_style_uniform_scales_width_and_fades_hairlines() {
        let viewport = [10., 20., 300., 200.];
        let style = EdgeStyle::new([255, 0, 0, 255], 1.5).with_pixels_per_point(2.);
        let uniform = style.uniform(viewport);
        assert_eq!(uniform.len(), EDGE_UNIFORM_BYTES);
        let values = floats(&uniform);
        // sRGB red becomes linear red; alpha stays unmultiplied.
        assert_eq!(&values[..4], &[1., 0., 0., 1.]);
        assert_eq!(&values[4..8], &viewport);
        // 1.5 logical px at scale 2 is 3 physical px: half width 1.5, full opacity.
        assert_eq!(&values[8..10], &[1.5, 1.]);
        // A 0.5 px line is drawn one pixel wide at half opacity.
        let hairline = floats(&EdgeStyle::new([0, 0, 0, 255], 0.5).uniform(viewport));
        assert_eq!(&hairline[8..10], &[0.5, 0.5]);
        let gray = floats(&EdgeStyle::new([128, 128, 128, 51], 1.).uniform(viewport));
        assert!((gray[0] - 0.2158).abs() < 1e-3, "{}", gray[0]);
        assert!((gray[3] - 0.2).abs() < 1e-6);
    }

    #[test]
    fn invisible_edge_styles_draw_nothing() {
        assert!(EdgeStyle::default().is_visible());
        assert_eq!(EdgeStyle::default().color, [0, 0, 0, 255]);
        for style in [
            EdgeStyle::hidden(),
            EdgeStyle::new([0, 0, 0, 255], -1.),
            EdgeStyle::new([0, 0, 0, 255], f32::NAN),
            EdgeStyle::new([0, 0, 0, 255], f32::INFINITY),
            EdgeStyle::new([0, 0, 0, 0], 1.),
            EdgeStyle::default().with_pixels_per_point(0.),
            EdgeStyle::default().with_pixels_per_point(f32::NAN),
            EdgeStyle::new([0, 0, 0, 255], f32::MAX).with_pixels_per_point(4.),
        ] {
            assert!(!style.is_visible(), "{style:?}");
            let values = floats(&style.uniform([0., 0., 1., 1.]));
            assert_eq!(&values[8..10], &[0., 0.], "{style:?}");
        }
    }

    #[test]
    fn edges_encode_relative_to_the_origin() {
        let mesh = Mesh3d::new(
            ObjectId(4),
            GroupId(0),
            vec![[0.; 3]; 3],
            vec![[0, 1, 2]],
            [255; 4],
        );
        assert!(encode_edges(&mesh, [0.; 3], 1e-4).unwrap().is_empty());
        let origin = [1000., 2000., 10.];
        let mesh = mesh.with_edges(vec![
            [[1000.5, 2000., 10.], [1001., 2001.25, 13.]],
            [[999., 1999., 10.], [1000., 2000., 10.]],
        ]);
        let values = floats(&encode_edges(&mesh, origin, 1e-4).unwrap());
        assert_eq!(values.len(), 2 * EDGE_BYTES / 4);
        assert_eq!(
            values,
            [0.5, 0., 0., 1., 1.25, 3., -1., -1., 0., 0., 0., 0.]
        );
    }

    #[test]
    fn edge_precision_failures_name_the_end_point_after_the_positions() {
        let mesh = Mesh3d::new(
            ObjectId(9),
            GroupId(0),
            vec![[0.; 3]; 3],
            vec![[0, 1, 2]],
            [255; 4],
        )
        .with_edges(vec![[[0.; 3], [1., 0., 0.]], [[0.; 3], [f64::NAN, 0., 0.]]]);
        assert_eq!(
            encode_edges(&mesh, [0.; 3], 1e-4),
            Err(GpuError::Precision {
                mesh: ObjectId(9),
                source: SceneError::Precision { vertex: 3 + 3 },
            })
        );
        assert!(matches!(
            encode_edges(&mesh, [0.; 3], f64::NAN),
            Err(GpuError::Precision {
                source: SceneError::InvalidBudget { .. },
                ..
            })
        ));
    }
}
