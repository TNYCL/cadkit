//! Rendering checks on a real adapter. They run only with `CADKIT_GPU_TESTS=1` (CI uses
//! Mesa lavapipe); otherwise they return immediately. Assertions are structural (pixel
//! colors at known positions) so they hold across conformant drivers.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::collections::BTreeSet;
use std::sync::OnceLock;

use cadkit_geom::{
    Arc, Circle, Curve, GeometryTolerance, LineSegment, Point2, Polyline, Transform2,
};
use cadkit_gpu::{
    EdgeStyle, GpuError, MeshRenderer, OrbitCamera, PlanRenderer, PlanTarget, RenderTargetCache,
    block_on, render_offscreen_with, render_texture_cached, submit_texture_cached, wgpu,
};
use cadkit_scene::{
    ChunkDraw, GroupId, GroupStyle, Mesh3d, MeshScene, ObjectId, Plan2d, Plan2dOptions, PlanItem,
    PlanView,
};

const W: u32 = 200;
const H: u32 = 100;

// Share one Vulkan instance/device across the test binary: creating and tearing down many
// Mesa lavapipe instances concurrently in the same process races inside the software driver.
static GPU: OnceLock<(wgpu::Instance, wgpu::Device, wgpu::Queue)> = OnceLock::new();

fn gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
    std::env::var_os("CADKIT_GPU_TESTS")?;
    let (_, device, queue) = GPU.get_or_init(|| {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("CADKIT_GPU_TESTS is set but no adapter is available");
        let info = adapter.get_info();
        eprintln!(
            "adapter: {} ({:?}, {})",
            info.name, info.backend, info.driver
        );
        let (device, queue) =
            block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        (instance, device, queue)
    });
    Some((device.clone(), queue.clone()))
}

fn line(x0: f64, y0: f64, x1: f64, y1: f64) -> Curve {
    Curve::Line(LineSegment {
        start: Point2::new(x0, y0),
        end: Point2::new(x1, y1),
    })
}

/// Draws `plan` into a white `Rgba8Unorm` target (premultiplied blending, as UI toolkits do).
fn draw_plan(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    plan: &mut Plan2d,
    view: &PlanView,
    overlay: &BTreeSet<ObjectId>,
) -> Vec<u8> {
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let mut renderer = PlanRenderer::new(device, format);
    draw_with(
        device,
        queue,
        &mut renderer,
        1,
        &texture,
        plan,
        view,
        overlay,
    )
}

/// Draws one frame of `plan` under `id` with an existing renderer.
#[allow(clippy::too_many_arguments)]
fn draw_with(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut PlanRenderer,
    id: u64,
    texture: &wgpu::Texture,
    plan: &mut Plan2d,
    view: &PlanView,
    overlay: &BTreeSet<ObjectId>,
) -> Vec<u8> {
    plan.prepare(view, |_| true);
    let frame = plan.frame(view, |_| true, overlay, true);
    assert!(
        frame.cpu.is_subset(overlay),
        "unexpected CPU objects {:?}",
        frame.cpu
    );
    paint(device, queue, renderer, id, texture, &frame.draws)
}

/// Paints `draws` under `id` into `texture`, cleared to white, and reads it back.
fn paint(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut PlanRenderer,
    id: u64,
    texture: &wgpu::Texture,
    draws: &[ChunkDraw],
) -> Vec<u8> {
    renderer.prepare(
        device,
        queue,
        id,
        draws,
        PlanTarget::new([0., 0., W as f32, H as f32], 1.),
    );
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let target = texture.create_view(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        });
        renderer.paint(&mut pass, id);
    }
    queue.submit([encoder.finish()]);
    read(device, queue, texture)
}

fn read(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<u8> {
    let stride = (W * 4).div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(stride * H),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: Some(H),
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        })
        .unwrap();
    let mapped = buffer.slice(..).get_mapped_range().unwrap();
    mapped
        .chunks(stride as usize)
        .flat_map(|row| row[..(W * 4) as usize].to_vec())
        .collect()
}

fn pixel(image: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = ((y * W + x) * 4) as usize;
    image[i..i + 4].try_into().unwrap()
}

#[test]
fn plan_strokes_land_on_their_pixels() {
    let Some((device, queue)) = gpu() else { return };
    let mut plan = Plan2d::new(Plan2dOptions::new());
    let black = [0, 0, 0, 255];
    // Canvas: 200 x 100 px, 10 px per unit, model (0, 0) at the canvas center (100, 50).
    plan.upsert(
        ObjectId(1),
        PlanItem::new(GroupId(0), vec![line(-8., 2., 8., 2.)], black, 3.),
    );
    plan.upsert(
        ObjectId(2),
        PlanItem::new(
            GroupId(0),
            vec![Curve::Circle(Circle {
                center: Point2::new(5., -2.),
                radius: 1.5,
            })],
            [255, 0, 0, 255],
            2.,
        ),
    );
    plan.upsert(
        ObjectId(3),
        PlanItem::new(
            GroupId(0),
            vec![Curve::Arc(Arc {
                center: Point2::new(-5., -2.),
                radius: 2.,
                start_angle: 0.,
                sweep_angle: std::f64::consts::PI,
            })],
            [0, 0, 255, 128],
            2.,
        ),
    );
    let view = PlanView::new(Point2::new(0., 0.), 10., [W as f64, H as f64], W as f64);
    let image = draw_plan(&device, &queue, &mut plan, &view, &BTreeSet::new());
    // The line at model y = 2 is pixel row 30 (y down), from x = 20 to 180.
    assert_eq!(pixel(&image, 100, 30), [0, 0, 0, 255]);
    assert_eq!(pixel(&image, 100, 36), [255, 255, 255, 255]);
    assert_eq!(pixel(&image, 10, 30), [255, 255, 255, 255]);
    // Circle ring at (150, 70) with radius 15 px: on the ring red, at the center background.
    assert_eq!(pixel(&image, 164, 70), [255, 0, 0, 255]);
    assert_eq!(pixel(&image, 150, 70), [255, 255, 255, 255]);
    // Upper half arc around (50, 70), radius 20 px, half-transparent blue over white.
    let top = pixel(&image, 50, 50);
    assert!(top[2] == 255 && (120..=135).contains(&top[0]), "{top:?}");
    assert_eq!(pixel(&image, 50, 90), [255, 255, 255, 255]);
    // The overlay cuts the line out of the GPU draw; the caller draws it instead.
    let image = draw_plan(
        &device,
        &queue,
        &mut plan,
        &view,
        &BTreeSet::from([ObjectId(1)]),
    );
    assert_eq!(pixel(&image, 100, 30), [255, 255, 255, 255]);
    assert_eq!(pixel(&image, 164, 70), [255, 0, 0, 255]);
}

#[test]
fn hairlines_fade_instead_of_thinning() {
    let Some((device, queue)) = gpu() else { return };
    let mut plan = Plan2d::new(Plan2dOptions::new());
    plan.upsert(
        ObjectId(1),
        PlanItem::new(
            GroupId(0),
            vec![line(-8., 0.05, 8., 0.05)],
            [0, 0, 0, 255],
            0.5,
        ),
    );
    let view = PlanView::new(Point2::new(0., 0.), 10., [W as f64, H as f64], W as f64);
    let image = draw_plan(&device, &queue, &mut plan, &view, &BTreeSet::new());
    // A 0.5 px line through the middle of pixel row 49 covers it at about half opacity.
    let value = pixel(&image, 100, 49)[0];
    assert!((100..=155).contains(&value), "{value}");
}

#[test]
fn one_renderer_follows_a_pan_over_many_frames() {
    let Some((device, queue)) = gpu() else { return };
    // Two vertical lines in different chunks, so each frame draws several chunks.
    let mut plan = Plan2d::new(Plan2dOptions::new().with_chunk_size(4.));
    let black = [0, 0, 0, 255];
    for (id, x) in [(1, 0.), (2, 6.)] {
        plan.upsert(
            ObjectId(id),
            PlanItem::new(GroupId(0), vec![line(x, -4., x, 4.)], black, 3.),
        );
    }
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let mut renderer = PlanRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
    // More frames than the renderer keeps, so position buffers of dropped frames are reused.
    for frame in 0..40u32 {
        let center = f64::from(frame % 7) - 3.;
        let view = PlanView::new(Point2::new(center, 0.), 10., [W as f64, H as f64], W as f64);
        let image = draw_with(
            &device,
            &queue,
            &mut renderer,
            u64::from(frame) + 1,
            &texture,
            &mut plan,
            &view,
            &BTreeSet::new(),
        );
        // 10 px per unit with model x = center at pixel column 100.
        let first = (100. - 10. * center) as u32;
        assert_eq!(pixel(&image, first, 50), [0, 0, 0, 255], "frame {frame}");
        assert_eq!(
            pixel(&image, first + 60, 50),
            [0, 0, 0, 255],
            "frame {frame}"
        );
        assert_eq!(
            pixel(&image, first + 5, 50),
            [255, 255, 255, 255],
            "frame {frame}"
        );
    }
    assert_eq!(renderer.chunk_buffers(), 2);
}

fn target(device: &wgpu::Device) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: W,
            height: H,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// Draws `plan` with a style per group; every object must be on the GPU.
fn draw_styled(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    plan: &mut Plan2d,
    view: &PlanView,
    style: impl Fn(GroupId) -> Option<GroupStyle> + Copy,
) -> Vec<u8> {
    plan.prepare_styled(view, style);
    let frame = plan.frame_styled(view, style, &BTreeSet::new(), true);
    assert!(
        frame.cpu.is_empty(),
        "unexpected CPU objects {:?}",
        frame.cpu
    );
    let mut renderer = PlanRenderer::new(device, wgpu::TextureFormat::Rgba8Unorm);
    paint(
        device,
        queue,
        &mut renderer,
        1,
        &target(device),
        &frame.draws,
    )
}

/// Largest difference of any channel between two images of the same size.
fn max_difference(first: &[u8], second: &[u8]) -> u8 {
    first
        .iter()
        .zip(second)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0)
}

/// Strokes with corners, arc pieces and full circles around the origin, within 2.5 units.
fn shapes() -> Vec<(ObjectId, Vec<Curve>, [u8; 4])> {
    let point = Point2::new;
    vec![
        (
            ObjectId(1),
            vec![Curve::Polyline(Polyline {
                points: vec![
                    point(-2.5, -1.5),
                    point(1., -1.5),
                    point(1., 0.5),
                    point(-2.5, 0.5),
                ],
                closed: true,
            })],
            [0, 0, 0, 255],
        ),
        (
            ObjectId(2),
            vec![Curve::Polyline(Polyline {
                points: vec![point(-2., 2.), point(0., 1.), point(2.4, 2.)],
                closed: false,
            })],
            [0, 120, 0, 255],
        ),
        (
            ObjectId(3),
            vec![Curve::Arc(Arc {
                center: point(1.5, -0.5),
                radius: 1.,
                start_angle: -0.4,
                sweep_angle: 2.6,
            })],
            [0, 0, 255, 128],
        ),
        (
            ObjectId(4),
            vec![Curve::Circle(Circle {
                center: point(-1.2, -0.4),
                radius: 0.7,
            })],
            [255, 0, 0, 255],
        ),
        (
            ObjectId(5),
            vec![line(-2.5, -2.2, 2.5, -1.9)],
            [90, 60, 30, 255],
        ),
    ]
}

#[test]
fn placed_groups_draw_like_transformed_geometry() {
    let Some((device, queue)) = gpu() else { return };
    // Turned, enlarged and moved; the result stays within the 20 x 10 unit canvas.
    let placement = Transform2::rotation(0.7)
        .then(Transform2::scale(1.5, 1.5))
        .then(Transform2::translation(2., 0.2));
    let tolerance = GeometryTolerance::default();
    let mut placed = Plan2d::new(Plan2dOptions::new());
    let mut moved = Plan2d::new(Plan2dOptions::new());
    for (id, curves, color) in shapes() {
        let transformed = curves
            .iter()
            .map(|curve| curve.transformed(placement, &tolerance).unwrap())
            .collect();
        placed.upsert(id, PlanItem::new(GroupId(0), curves, color, 2.));
        moved.upsert(id, PlanItem::new(GroupId(0), transformed, color, 2.));
    }
    let view = PlanView::new(Point2::new(0., 0.), 10., [W as f64, H as f64], W as f64);
    let style = |_| Some(GroupStyle::new().with_transform(placement));
    let drawn = draw_styled(&device, &queue, &mut placed, &view, style);
    let expected = draw_styled(&device, &queue, &mut moved, &view, |_| {
        Some(GroupStyle::new())
    });
    let inked = expected
        .chunks(4)
        .filter(|p| p[0] < 200 || p[1] < 200 || p[2] < 200);
    assert!(inked.count() > 500, "the shapes are on the canvas");
    let difference = max_difference(&drawn, &expected);
    assert!(
        difference <= 3,
        "placed and transformed strokes differ by {difference}"
    );
}

#[test]
fn group_color_replaces_object_colors() {
    let Some((device, queue)) = gpu() else { return };
    let view = PlanView::new(Point2::new(0., 0.), 10., [W as f64, H as f64], W as f64);
    for color in [[200, 30, 0, 255], [0, 0, 255, 128]] {
        let mut recolored = Plan2d::new(Plan2dOptions::new());
        let mut painted = Plan2d::new(Plan2dOptions::new());
        for (id, curves, own) in shapes() {
            recolored.upsert(id, PlanItem::new(GroupId(0), curves.clone(), own, 2.));
            painted.upsert(id, PlanItem::new(GroupId(0), curves, color, 2.));
        }
        let style = |_| Some(GroupStyle::new().with_color(Some(color)));
        let drawn = draw_styled(&device, &queue, &mut recolored, &view, style);
        let expected = draw_styled(&device, &queue, &mut painted, &view, |_| {
            Some(GroupStyle::new())
        });
        assert_eq!(max_difference(&drawn, &expected), 0, "{color:?}");
    }
}

fn quad(id: u64, z: f64, color: [u8; 4]) -> Mesh3d {
    Mesh3d::new(
        ObjectId(id),
        GroupId(0),
        vec![[-1., -1., z], [1., -1., z], [1., 1., z], [-1., 1., z]],
        vec![[0, 1, 2], [0, 2, 3]],
        color,
    )
}

#[test]
fn meshes_render_lit_and_depth_tested() {
    let Some((device, queue)) = gpu() else { return };
    // Looking down from above at a 2 x 2 square on z = 0 and a red one at z = 0.5 on top.
    let camera = OrbitCamera::new([0., 0., 0.], 0., 1.5, 10., 0.6);
    let scene = MeshScene::new(
        1,
        vec![
            quad(1, 0., [0, 200, 0, 255]),
            quad(2, 0.5, [200, 0, 0, 255]),
        ],
    );
    let image = block_on(render_offscreen_with(&device, &queue, &scene, camera, W, H)).unwrap();
    let center = pixel(&image, W / 2, H / 2);
    assert!(center[0] > 100 && center[1] < 20, "{center:?}");
    let corner = pixel(&image, 2, 2);
    assert!(
        corner[0] < 80 && corner[1] < 80 && corner[2] < 80,
        "{corner:?}"
    );
}

#[test]
fn mesh_errors_are_typed() {
    let Some((device, queue)) = gpu() else { return };
    let camera = OrbitCamera::new([0., 0., 0.], 0., 1.0, 10., 0.6);
    let render = |scene: &MeshScene, camera| {
        block_on(render_offscreen_with(&device, &queue, scene, camera, W, H))
    };
    assert_eq!(
        render(
            &MeshScene::new(1, vec![quad(7, 0., [9, 9, 9, 128])]),
            camera
        ),
        Err(GpuError::Translucent(ObjectId(7)))
    );
    let mut broken = quad(8, 0., [9, 9, 9, 255]);
    broken.triangles.push([0, 1, 9]);
    assert_eq!(
        render(&MeshScene::new(1, vec![broken]), camera),
        Err(GpuError::InvalidTriangle(ObjectId(8)))
    );
    assert_eq!(
        render(&MeshScene::new(1, vec![]), camera),
        Err(GpuError::EmptyScene)
    );
    assert_eq!(
        render(
            &MeshScene::new(1, vec![quad(1, 0., [9, 9, 9, 255])]).with_complete(false),
            camera
        ),
        Err(GpuError::IncompleteScene)
    );
    let bad = OrbitCamera::new([0., 0., 0.], 0., 2.0, 10., 0.6);
    assert_eq!(
        render(&MeshScene::new(1, vec![quad(1, 0., [9, 9, 9, 255])]), bad),
        Err(GpuError::InvalidCamera)
    );
    let renderer = block_on(MeshRenderer::new(
        &device,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    ))
    .unwrap();
    let far = MeshScene::new(1, vec![quad(3, 1e9 + 0.3, [9, 9, 9, 255])]);
    assert!(matches!(
        block_on(renderer.prepare(&device, &far, camera, 2., 1e-4)),
        Err(GpuError::Precision {
            mesh: ObjectId(3),
            ..
        })
    ));
}

#[test]
fn submit_texture_cached_submits_without_waiting_and_reuses_targets() {
    let Some((device, queue)) = gpu() else { return };
    let camera = OrbitCamera::new([0., 0., 0.], 0., 1.5, 10., 0.6);
    let scene = MeshScene::new(1, vec![quad(1, 0., [200, 30, 30, 255])]);
    let renderer = block_on(MeshRenderer::new(
        &device,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    ))
    .unwrap();
    let prepared =
        block_on(renderer.prepare(&device, &scene, camera, W as f32 / H as f32, 1e-4)).unwrap();
    let mut targets = cadkit_gpu::RenderTargetCache::default();
    let recycler = targets.recycler();

    let (first, sub1) = block_on(cadkit_gpu::submit_texture_cached(
        &device,
        &queue,
        &renderer,
        &prepared,
        W,
        H,
        &mut targets,
    ))
    .unwrap();
    device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(sub1),
            timeout: Some(std::time::Duration::from_secs(10)),
        })
        .unwrap();
    assert_eq!((first.width, first.height), (W, H));
    recycler.recycle(first);

    let (second, sub2) = block_on(cadkit_gpu::submit_texture_cached(
        &device,
        &queue,
        &renderer,
        &prepared,
        W,
        H,
        &mut targets,
    ))
    .unwrap();
    device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(sub2),
            timeout: Some(std::time::Duration::from_secs(10)),
        })
        .unwrap();
    assert_eq!((second.width, second.height), (W, H));
    assert_eq!(targets.stats().color_allocations, 1);
    assert_eq!(targets.stats().color_reuses, 1);
}

#[test]
fn prepare_with_epoch_ages_chunks_by_visual_frame_not_band_count() {
    let Some((device, queue)) = gpu() else { return };
    let mut plan = Plan2d::new(Plan2dOptions::new());
    plan.upsert(
        ObjectId(1),
        PlanItem::new(
            GroupId(0),
            vec![Curve::Line(LineSegment {
                start: Point2::new(0., 0.),
                end: Point2::new(5., 0.),
            })],
            [255, 0, 0, 255],
            2.,
        ),
    );
    let view = PlanView::new(Point2::new(2.5, 0.), 20., [W as f64, H as f64], W as f64);
    plan.prepare(&view, |_| true);
    let frame = plan.frame(&view, |_| true, &Default::default(), true);
    assert!(!frame.draws.is_empty());

    let mut renderer = PlanRenderer::new(&device, wgpu::TextureFormat::Rgba8Unorm);
    let target = PlanTarget::new([0., 0., W as f32, H as f32], 1.);
    // Upload chunk on epoch 1, then run 800 empty band prepares spanning only 160 visual epochs
    // (5 bands per frame). With per-call aging the chunk would be evicted after 600 calls;
    // with explicit epoch aging it stays resident until 600 visual frames have elapsed.
    renderer.prepare_with_epoch(&device, &queue, 1, 1, &frame.draws, target);
    assert_eq!(renderer.chunk_buffers(), 1);
    let mut paint_id = 2u64;
    for epoch in 2..=160u64 {
        for _band in 0..5 {
            renderer.prepare_with_epoch(&device, &queue, paint_id, epoch, &[], target);
            paint_id += 1;
        }
    }
    assert_eq!(renderer.chunk_buffers(), 1);
    // Advancing past 600 visual epochs evicts the unused chunk on the next 64-epoch scan.
    renderer.prepare_with_epoch(&device, &queue, paint_id, 640, &[], target);
    assert_eq!(renderer.chunk_buffers(), 0);
}

/// Renders `scene` on a white background with `style` (the default when `None`) through
/// `render_texture_cached` and reads it back.
fn render_edged(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &MeshScene,
    camera: OrbitCamera,
    style: Option<EdgeStyle>,
) -> Vec<u8> {
    let renderer = block_on(MeshRenderer::new(
        device,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    ))
    .unwrap();
    let mut prepared =
        block_on(renderer.prepare(device, scene, camera, W as f32 / H as f32, 1e-4)).unwrap();
    if let Some(style) = style {
        prepared.set_edge_style(queue, style);
    }
    let mut targets = RenderTargetCache::default();
    targets.set_background_srgb([255, 255, 255]);
    let image = block_on(render_texture_cached(
        device,
        queue,
        &renderer,
        &prepared,
        W,
        H,
        &mut targets,
    ))
    .unwrap();
    read(device, queue, &image.texture)
}

/// Pixel position of a model point (the camera target is the origin).
fn project(camera: OrbitCamera, point: [f64; 3]) -> (u32, u32) {
    let m = camera.matrix(W as f32 / H as f32).unwrap();
    let v = [point[0] as f32, point[1] as f32, point[2] as f32, 1.];
    let clip: Vec<f32> = (0..4)
        .map(|row| (0..4).map(|col| m[col * 4 + row] * v[col]).sum())
        .collect();
    let x = (clip[0] / clip[3] * 0.5 + 0.5) * W as f32;
    let y = (0.5 - clip[1] / clip[3] * 0.5) * H as f32;
    (x as u32, y as u32)
}

fn is_dark(pixel: [u8; 4]) -> bool {
    pixel[..3].iter().all(|&c| c < 60)
}

fn dark_pixels(image: &[u8]) -> usize {
    image
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| is_dark(**p))
        .count()
}

/// The four sides of `quad(_, z, _)`.
fn outline(z: f64) -> Vec<[[f64; 3]; 2]> {
    let corners = [[-1., -1., z], [1., -1., z], [1., 1., z], [-1., 1., z]];
    (0..4).map(|i| [corners[i], corners[(i + 1) % 4]]).collect()
}

#[test]
fn edges_outline_faces_without_changing_them() {
    let Some((device, queue)) = gpu() else { return };
    let camera = OrbitCamera::new([0., 0., 0.], 0.3, 1.2, 10., 0.6);
    let plain = MeshScene::new(1, vec![quad(1, 0., [0, 200, 0, 255])]);
    let edged = MeshScene::new(
        1,
        vec![quad(1, 0., [0, 200, 0, 255]).with_edges(outline(0.))],
    );
    let without = render_edged(&device, &queue, &plain, camera, None);
    let with = render_edged(
        &device,
        &queue,
        &edged,
        camera,
        Some(EdgeStyle::new([0, 0, 0, 255], 2.)),
    );
    assert_eq!(dark_pixels(&without), 0);
    // Every side is drawn along its whole length.
    for [a, b] in outline(0.) {
        for t in [0.1, 0.3, 0.5, 0.7, 0.9] {
            let point = [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t);
            let (x, y) = project(camera, point);
            assert!(is_dark(pixel(&with, x, y)), "{point:?} at ({x}, {y})");
        }
    }
    // The faces keep their color away from the edges, and the background stays clear.
    let (x, y) = project(camera, [0., 0., 0.]);
    assert_eq!(pixel(&with, x, y), pixel(&without, x, y));
    assert_eq!(pixel(&with, 2, 2), [255, 255, 255, 255]);
    // A hidden style draws exactly the scene without edges.
    let hidden = render_edged(&device, &queue, &edged, camera, Some(EdgeStyle::hidden()));
    assert_eq!(hidden, without);
}

#[test]
fn edges_behind_faces_stay_hidden() {
    let Some((device, queue)) = gpu() else { return };
    let camera = OrbitCamera::new([0., 0., 0.], 0., 1.5, 10., 0.6);
    let style = Some(EdgeStyle::new([0, 0, 0, 255], 3.));
    let line = |z| vec![[[-0.5, 0., z], [0.5, 0., z]]];
    // The edge lies on the lower square; the upper red one covers it.
    let covered = MeshScene::new(
        1,
        vec![
            quad(1, 0., [0, 200, 0, 255]).with_edges(line(0.)),
            quad(2, 0.5, [200, 0, 0, 255]),
        ],
    );
    let image = render_edged(&device, &queue, &covered, camera, style);
    assert_eq!(dark_pixels(&image), 0);
    let (x, y) = project(camera, [0., 0., 0.5]);
    assert!(pixel(&image, x, y)[0] > 100, "{:?}", pixel(&image, x, y));
    // On the upper square the same edge is visible.
    let on_top = MeshScene::new(
        1,
        vec![
            quad(1, 0., [0, 200, 0, 255]),
            quad(2, 0.5, [200, 0, 0, 255]).with_edges(line(0.5)),
        ],
    );
    let image = render_edged(&device, &queue, &on_top, camera, style);
    assert!(is_dark(pixel(&image, x, y)), "{:?}", pixel(&image, x, y));
}

#[test]
fn edges_on_grazing_faces_do_not_flicker_into_them() {
    let Some((device, queue)) = gpu() else { return };
    // A low camera sees the square at a steep depth slope; edges across its middle, one
    // across and one along the view direction, must stay visible over their whole length.
    let camera = OrbitCamera::new([0., 0., 0.], 0.4, 0.2, 6., 0.6);
    let edges = vec![
        [[-0.8, 0., 0.], [0.8, 0., 0.]],
        [[0., -0.8, 0.], [0., 0.8, 0.]],
    ];
    let scene = MeshScene::new(
        1,
        vec![quad(1, 0., [0, 200, 0, 255]).with_edges(edges.clone())],
    );
    let image = render_edged(
        &device,
        &queue,
        &scene,
        camera,
        Some(EdgeStyle::new([0, 0, 0, 255], 2.)),
    );
    for [a, b] in edges {
        for step in 1..10 {
            let t = f64::from(step) / 10.;
            let point = [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t);
            let (x, y) = project(camera, point);
            assert!(
                is_dark(pixel(&image, x, y)),
                "{point:?} at ({x}, {y}): {:?}",
                pixel(&image, x, y)
            );
        }
    }
}

/// Sum of the channel differences between two images of the same size.
fn ink(image: &[u8], background: &[u8]) -> u64 {
    image
        .iter()
        .zip(background)
        .map(|(a, b)| u64::from(a.abs_diff(*b)))
        .sum()
}

#[test]
fn edge_width_follows_the_scale_factor() {
    let Some((device, queue)) = gpu() else { return };
    let camera = OrbitCamera::new([0., 0., 0.], 0., 1.5, 10., 0.6);
    let plain = render_edged(
        &device,
        &queue,
        &MeshScene::new(1, vec![quad(1, 0., [0, 200, 0, 255])]),
        camera,
        None,
    );
    let scene = MeshScene::new(
        1,
        vec![quad(1, 0., [0, 200, 0, 255]).with_edges(outline(0.))],
    );
    let drawn = |style| render_edged(&device, &queue, &scene, camera, Some(style));
    let black = [0, 0, 0, 255];
    let thin = ink(&drawn(EdgeStyle::new(black, 1.)), &plain);
    let scaled = ink(
        &drawn(EdgeStyle::new(black, 1.).with_pixels_per_point(3.)),
        &plain,
    );
    let hairline = ink(&drawn(EdgeStyle::new(black, 0.25)), &plain);
    // The outline is about 130 pixels long.
    assert!(thin > 100 * 255, "{thin}");
    assert!(scaled > 2 * thin, "{thin} -> {scaled}");
    assert!(hairline > 0 && hairline < thin / 2, "{hairline} vs {thin}");
    // Colors other than black are drawn too.
    let red = drawn(EdgeStyle::new([255, 0, 0, 255], 3.));
    let (x, y) = project(camera, [0., -1., 0.]);
    let p = pixel(&red, x, y);
    assert!(p[0] > 200 && p[1] < 60 && p[2] < 60, "{p:?}");
}

#[test]
fn edges_crossing_the_camera_plane_are_clipped() {
    let Some((device, queue)) = gpu() else { return };
    let camera = OrbitCamera::new([0., 0., 0.], 0., 1.2, 5., 0.6);
    // From the square to far behind the eye.
    let scene = MeshScene::new(
        1,
        vec![quad(1, 0., [0, 200, 0, 255]).with_edges(vec![[[0.5, 0.5, 0.], [8., 1.5, 40.]]])],
    );
    let image = render_edged(
        &device,
        &queue,
        &scene,
        camera,
        Some(EdgeStyle::new([0, 0, 0, 255], 2.)),
    );
    let dark = dark_pixels(&image);
    assert!(dark > 0 && dark < (W * H / 5) as usize, "{dark}");
    let (x, y) = project(camera, [0.5, 0.5, 0.]);
    assert!(is_dark(pixel(&image, x, y)), "{:?}", pixel(&image, x, y));
}

#[test]
fn submitted_and_waited_frames_draw_the_same_edges() {
    let Some((device, queue)) = gpu() else { return };
    let camera = OrbitCamera::new([0., 0., 0.], 0.3, 1.2, 10., 0.6);
    let scene = MeshScene::new(
        1,
        vec![quad(1, 0., [0, 200, 0, 255]).with_edges(outline(0.))],
    );
    let renderer = block_on(MeshRenderer::new(
        &device,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    ))
    .unwrap();
    let mut prepared =
        block_on(renderer.prepare(&device, &scene, camera, W as f32 / H as f32, 1e-4)).unwrap();
    assert_eq!(prepared.edge_count(), 4);
    let style = EdgeStyle::new([0, 0, 0, 255], 1.5).with_pixels_per_point(1.5);
    prepared.set_edge_style(&queue, style);
    assert_eq!(prepared.edge_style(), style);
    let mut targets = RenderTargetCache::default();
    targets.set_background_srgb([255, 255, 255]);
    let (submitted, submission) = block_on(submit_texture_cached(
        &device,
        &queue,
        &renderer,
        &prepared,
        W,
        H,
        &mut targets,
    ))
    .unwrap();
    device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(std::time::Duration::from_secs(10)),
        })
        .unwrap();
    let submitted = read(&device, &queue, &submitted.texture);
    let waited = render_edged(&device, &queue, &scene, camera, Some(style));
    assert!(dark_pixels(&submitted) > 60);
    assert_eq!(submitted, waited);
}

#[test]
fn edges_update_with_their_mesh() {
    let Some((device, queue)) = gpu() else { return };
    let camera = OrbitCamera::new([0., 0., 0.], 0., 1.5, 10., 0.6);
    let line = |y| vec![[[-0.8, y, 0.], [0.8, y, 0.]]];
    let scene = |y| MeshScene::new(1, vec![quad(1, 0., [0, 200, 0, 255]).with_edges(line(y))]);
    let renderer = block_on(MeshRenderer::new(
        &device,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    ))
    .unwrap();
    let mut prepared =
        block_on(renderer.prepare(&device, &scene(0.5), camera, W as f32 / H as f32, 1e-4))
            .unwrap();
    prepared.set_edge_style(&queue, EdgeStyle::new([0, 0, 0, 255], 2.));
    assert!(prepared.update_meshes(&queue, &scene(-0.5), 1e-4).unwrap());
    let mut targets = RenderTargetCache::default();
    targets.set_background_srgb([255, 255, 255]);
    let image = block_on(render_texture_cached(
        &device,
        &queue,
        &renderer,
        &prepared,
        W,
        H,
        &mut targets,
    ))
    .unwrap();
    let image = read(&device, &queue, &image.texture);
    let (x, y) = project(camera, [0., -0.5, 0.]);
    assert!(is_dark(pixel(&image, x, y)));
    let (x, y) = project(camera, [0., 0.5, 0.]);
    assert!(!is_dark(pixel(&image, x, y)));
    // A different number of edges needs a new preparation.
    let more = MeshScene::new(
        2,
        vec![quad(1, 0., [0, 200, 0, 255]).with_edges(outline(0.))],
    );
    assert!(!prepared.update_meshes(&queue, &more, 1e-4).unwrap());
}

#[test]
fn painted_edges_need_the_viewport_of_the_pass() {
    let Some((device, queue)) = gpu() else { return };
    let camera = OrbitCamera::new([0., 0., 0.], 0.3, 1.2, 10., 0.6);
    let scene = MeshScene::new(
        1,
        vec![quad(1, 0., [0, 200, 0, 255]).with_edges(outline(0.))],
    );
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let renderer = block_on(MeshRenderer::new(&device, format)).unwrap();
    let mut prepared =
        block_on(renderer.prepare(&device, &scene, camera, W as f32 / H as f32, 1e-4)).unwrap();
    let style = EdgeStyle::new([0, 0, 0, 255], 2.);
    prepared.set_edge_style(&queue, style);
    let texture = |format| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: W,
                height: H,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    };
    let color = texture(format);
    let depth = texture(wgpu::TextureFormat::Depth32Float);
    let paint = |prepared: &cadkit_gpu::PreparedMeshes| {
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let color = color.create_view(&Default::default());
            let depth = depth.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            renderer.paint(&mut pass, prepared);
        }
        queue.submit([encoder.finish()]);
        read(&device, &queue, &color)
    };
    // Without a viewport only the faces are drawn.
    assert_eq!(dark_pixels(&paint(&prepared)), 0);
    prepared.set_edge_viewport(&queue, [0., 0., W as f32, H as f32]);
    let edged = paint(&prepared);
    assert!(dark_pixels(&edged) > 60);
    assert_eq!(
        edged,
        render_edged(&device, &queue, &scene, camera, Some(style))
    );
    prepared.set_edge_viewport(&queue, [0., 0., 0., H as f32]);
    assert_eq!(dark_pixels(&paint(&prepared)), 0);
}
