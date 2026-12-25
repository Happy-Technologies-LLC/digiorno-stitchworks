//! Render into a regular egui texture so the canvas gets its own
//! clipping and antialiasing without changing the rest of the application's UI.
use super::{
    View,
    scene::{Scene, Stitch},
};
use anyhow::{Context, Result, bail};
use eframe::{
    egui_wgpu::RenderState,
    wgpu::{self, util::DeviceExt},
};
use egui::{Rect, TextureId, Vec2};

const COLOR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
// R16Float avoids 8-bit height banding on multi-layer crossings while remaining core WebGPU.
const HEIGHT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth24Plus;

struct Geometry {
    bounds: Rect,
    counts: Vec<u32>,
    instances: wgpu::Buffer,
}

pub(super) struct Renderer {
    cloth: wgpu::RenderPipeline,
    shadows: wgpu::RenderPipeline,
    thread: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    bindings: wgpu::BindGroup,
    indices: wgpu::Buffer,
    coarse_start: u32,
    geometry: Option<Geometry>,
    target: Option<Target>,
    last_frame: Option<(View, u32)>,
}

impl Renderer {
    pub fn new(gpu: &RenderState) -> Self {
        Self::from_device(&gpu.device)
    }

    pub fn from_device(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("embroidery.wgsl"));
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Embroidery view"),
            size: size_of::<View>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Embroidery view"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Embroidery view"),
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Embroidery"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let instance_layout = [wgpu::VertexBufferLayout {
            array_stride: size_of::<Stitch>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![
                0 => Float32x4, 1 => Float32x3, 2 => Unorm8x4, 3 => Uint32
            ],
        }];
        let surfaces = [Some(COLOR.into()), Some(HEIGHT.into())];
        let shadow = [Some(wgpu::ColorTargetState {
            format: COLOR,
            blend: Some(wgpu::BlendState::ALPHA_BLENDING),
            write_mask: wgpu::ColorWrites::ALL,
        })];
        let pipeline =
            |vertex, fragment, buffers: &[wgpu::VertexBufferLayout<'_>], shadows: bool| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(fragment),
                    layout: (!shadows).then_some(&pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some(vertex),
                        buffers,
                        compilation_options: Default::default(),
                    },
                    // The tubes wind outwards. Only draw their visible faces so
                    // the back of a tube cannot paint over its own highlights.
                    primitive: wgpu::PrimitiveState {
                        cull_mode: Some(wgpu::Face::Back),
                        ..Default::default()
                    },
                    depth_stencil: (!shadows).then_some(wgpu::DepthStencilState {
                        format: DEPTH,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some(fragment),
                        targets: if shadows { &shadow } else { &surfaces },
                        compilation_options: Default::default(),
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            };

        // Each index addresses one of 11 rings of 12 vertices in thread_vertex.
        // At a distance reuse just the silhouette and crown of the same mesh.
        let mut indices = Vec::<u16>::new();
        append_tube(
            &mut indices,
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 0],
        );
        let coarse_start = indices.len() as u32;
        append_tube(
            &mut indices,
            &[0, 3, 5, 7, 10],
            &[0, 2, 3, 4, 6, 8, 9, 10, 0],
        );
        Self {
            cloth: pipeline("cloth_vertex", "cloth_color", &[], false),
            shadows: pipeline("cloth_vertex", "contact_shadows", &[], true),
            thread: pipeline("thread_vertex", "thread_color", &instance_layout, false),
            uniform,
            bindings,
            coarse_start,
            indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Thread mesh"),
                contents: bytemuck::cast_slice(&indices),
                usage: wgpu::BufferUsages::INDEX,
            }),
            geometry: None,
            target: None,
            last_frame: None,
        }
    }

    pub fn invalidate(&mut self) {
        self.geometry = None;
        self.last_frame = None;
    }

    pub fn prepare(
        &mut self,
        gpu: &RenderState,
        radius: f32,
        build: impl FnOnce() -> Scene,
    ) -> Rect {
        self.prepare_on_device(&gpu.device, radius, build)
    }

    pub fn prepare_on_device(
        &mut self,
        device: &wgpu::Device,
        radius: f32,
        build: impl FnOnce() -> Scene,
    ) -> Rect {
        if self
            .last_frame
            .is_some_and(|(view, _)| view.radius != radius)
        {
            self.invalidate();
        }
        self.geometry
            .get_or_insert_with(|| {
                let mut scene = build();
                scene.layer_stitches(radius);
                Geometry {
                    bounds: scene.bounds,
                    counts: scene.counts,
                    instances: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("Top stitches"),
                        contents: bytemuck::cast_slice(&scene.stitches),
                        usage: wgpu::BufferUsages::VERTEX,
                    }),
                }
            })
            .bounds
    }

    pub fn cached_frame(&self, view: View, visible: usize) -> Option<(TextureId, View)> {
        let (old, count) = self.last_frame?;
        let same_content = old
            == View {
                focus: old.focus,
                half_extent: old.half_extent,
                ..view
            }
            && self.geometry.as_ref()?.counts[visible] == count;
        same_content.then_some((self.target.as_ref()?.id, old))
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_passes(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: [u32; 2],
        color_view: &wgpu::TextureView,
        height_view: &wgpu::TextureView,
        depth_view: &wgpu::TextureView,
        shadow_inputs: &wgpu::BindGroup,
        view: View,
        count: u32,
    ) -> wgpu::CommandEncoder {
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&view));
        let geometry = self.geometry.as_ref().unwrap();
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Embroidery"),
                color_attachments: &[
                    Some(attachment(color_view, wgpu::LoadOp::Clear(wgpu::Color::BLACK))),
                    Some(attachment(height_view, wgpu::LoadOp::Clear(wgpu::Color::BLACK))),
                ],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.bindings, &[]);
            pass.set_pipeline(&self.cloth);
            pass.draw(0..3, 0..1);
            if count > 0 {
                pass.set_vertex_buffer(0, geometry.instances.slice(..));
                pass.set_pipeline(&self.thread);
                pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint16);
                let diameter_pixels = view.radius * size[0] as f32 / view.half_extent[0];
                let range = if diameter_pixels < 4.0 {
                    self.coarse_start..(self.indices.size() / 2) as u32
                } else {
                    0..self.coarse_start
                };
                // Sewing order only breaks ties at equal surface depth.
                pass.draw_indexed(range, 0, 0..count);
            }
        }
        if count > 0 {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Contact shadows"),
                color_attachments: &[Some(attachment(color_view, wgpu::LoadOp::Load))],
                ..Default::default()
            });
            pass.set_bind_group(0, shadow_inputs, &[]);
            pass.set_pipeline(&self.shadows);
            pass.draw(0..3, 0..1);
        }
        encoder
    }

    pub fn draw(
        &mut self,
        gpu: &RenderState,
        pixels: Vec2,
        view: View,
        visible: usize,
    ) -> TextureId {
        let count = self.geometry.as_ref().unwrap().counts[visible];
        let size = target_size(pixels, gpu.device.limits().max_texture_dimension_2d);
        if self
            .target
            .as_ref()
            .is_none_or(|target| target.size != size)
        {
            self.target = Some(Target::new(gpu, size, &self.uniform, &self.shadows));
            self.last_frame = None;
        }
        let target = self.target.as_ref().unwrap();
        if self.last_frame == Some((view, count)) {
            return target.id;
        }
        self.last_frame = Some((view, count));
        let encoder = self.encode_passes(
            &gpu.device,
            &gpu.queue,
            size,
            &target.color,
            &target.height,
            &target.depth,
            &target.shadow_inputs,
            view,
            count,
        );
        gpu.queue.submit([encoder.finish()]);
        target.id
    }

    /// Render an arbitrary-resolution offscreen RGBA image (`width * height * 4` bytes)
    /// for PNG mockup export from either the live GUI device or a headless CLI device.
    pub fn render_offscreen_rgba(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        view: View,
        visible: usize,
    ) -> Result<Vec<u8>> {
        let max_dim = device.limits().max_texture_dimension_2d;
        if width == 0 || height == 0 || width > max_dim || height > max_dim {
            bail!("3D render size {width}×{height} exceeds device limit {max_dim}");
        }
        let geometry = self
            .geometry
            .as_ref()
            .context("3D scene geometry was not prepared before rendering")?;
        let count = geometry.counts[visible.min(geometry.counts.len().saturating_sub(1))];

        let make_tex = |format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Embroidery offscreen"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | usage,
                view_formats: &[],
            })
        };
        let color_tex = make_tex(COLOR, wgpu::TextureUsages::COPY_SRC);
        let color_view = color_tex.create_view(&Default::default());
        let height_tex = make_tex(HEIGHT, wgpu::TextureUsages::TEXTURE_BINDING);
        let height_view = height_tex.create_view(&Default::default());
        let depth_tex = make_tex(DEPTH, wgpu::TextureUsages::empty());
        let depth_view = depth_tex.create_view(&Default::default());
        let shadow_inputs = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Offscreen contact shadows"),
            layout: &self.shadows.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&height_view),
                },
            ],
        });

        let mut encoder = self.encode_passes(
            device,
            queue,
            [width, height],
            &color_view,
            &height_view,
            &depth_view,
            &shadow_inputs,
            view,
            count,
        );

        let unpadded_row = width * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_row = unpadded_row.div_ceil(align) * align;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("3D PNG readback"),
            size: u64::from(padded_row) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            color_tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);

        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| anyhow::anyhow!("GPU poll failed: {e:?}"))?;
        rx.recv()
            .context("receiving GPU readback status")?
            .map_err(|e| anyhow::anyhow!("mapping GPU readback buffer failed: {e:?}"))?;

        let mapped = readback.slice(..).get_mapped_range();
        let mut rgba = Vec::with_capacity((unpadded_row * height) as usize);
        for row in 0..height as usize {
            let start = row * padded_row as usize;
            rgba.extend_from_slice(&mapped[start..start + unpadded_row as usize]);
        }
        drop(mapped);
        readback.unmap();
        Ok(rgba)
    }
}

fn attachment(
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPassColorAttachment<'_> {
    wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
            load,
            store: wgpu::StoreOp::Store,
        },
    }
}

fn append_tube(indices: &mut Vec<u16>, rings: &[u16], sides: &[u16]) {
    for ring in rings.windows(2) {
        for side in sides.windows(2) {
            let a = ring[0] * 12;
            let b = ring[1] * 12;
            indices.extend([
                a + side[0],
                b + side[0],
                a + side[1],
                a + side[1],
                b + side[0],
                b + side[1],
            ]);
        }
    }
}

// Linear filtering resolves four subpixels per pixel on typical canvases.
// Bound the cost on high-DPI displays and during window resizing.
fn target_size(pixels: Vec2, limit: u32) -> [u32; 2] {
    let scale = (6_000_000.0 / (pixels.x * pixels.y))
        .sqrt()
        .min(limit as f32 / pixels.max_elem())
        .min(2.0);
    [pixels.x, pixels.y].map(|v| (v * scale).round().max(1.0) as u32)
}

struct Target {
    gpu: RenderState,
    id: TextureId,
    size: [u32; 2],
    color: wgpu::TextureView,
    height: wgpu::TextureView,
    depth: wgpu::TextureView,
    shadow_inputs: wgpu::BindGroup,
}

impl Target {
    fn new(
        gpu: &RenderState,
        size: [u32; 2],
        uniform: &wgpu::Buffer,
        shadows: &wgpu::RenderPipeline,
    ) -> Self {
        let make_view = |format, extra| {
            gpu.device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("Embroidery canvas"),
                    size: wgpu::Extent3d {
                        width: size[0],
                        height: size[1],
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | extra,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let mut color_usage = wgpu::TextureUsages::TEXTURE_BINDING;
        if cfg!(test) {
            color_usage |= wgpu::TextureUsages::COPY_SRC;
        }
        let color = make_view(COLOR, color_usage);
        let height = make_view(HEIGHT, wgpu::TextureUsages::TEXTURE_BINDING);
        let shadow_inputs = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Contact shadows"),
            layout: &shadows.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&height),
                },
            ],
        });
        let id = gpu.renderer.write().register_native_texture(
            &gpu.device,
            &color,
            wgpu::FilterMode::Linear,
        );
        Self {
            gpu: gpu.clone(),
            id,
            size,
            color,
            height,
            depth: make_view(DEPTH, wgpu::TextureUsages::empty()),
            shadow_inputs,
        }
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        self.gpu.renderer.write().free_texture(&self.id);
    }
}

#[test]
fn later_fill_covers_higher_underlay_only_at_the_crossing() {
    let Some(gpu) = super::super::tests::preview_gpu() else {
        return;
    };
    let mut renderer = Renderer::new(&gpu);
    renderer.prepare(&gpu, 0.18, || Scene {
        bounds: Rect::from_center_size(Default::default(), Vec2::splat(2.0)),
        counts: vec![0, 1, 2],
        stitches: vec![
            Stitch {
                ends: [-1.0, 0.0, 1.0, 0.0],
                lift: [0.3; 3],
                color: [255, 0, 0, 255],
                source_thread: 0,
            },
            Stitch {
                ends: [0.0, -1.0, 0.0, 1.0],
                lift: [0.0; 3],
                color: [0, 0, 255, 255],
                source_thread: 1,
            },
        ],
    });
    let view = View {
        focus: [0.0; 2],
        half_extent: [1.0; 2],
        right: [1.0, 0.0],
        tilt: [0.0, 1.0],
        cloth: [0.5; 3],
        radius: 0.18,
        light: [0.8, 0.0, 0.6],
        solo: u32::MAX,
        fabric: 0,
        finish: 0,
        _pad: [0; 2],
    };
    renderer.draw(&gpu, Vec2::splat(32.0), view, 2);
    let target = renderer.target.as_ref().unwrap();
    let [width, height] = target.size;
    let pixels = read_row(&gpu, target, height / 2);
    let pixel = |x: u32| &pixels[x as usize * 4..][..4];
    let exposed = pixel(width / 4);
    let covered = pixel(width / 2);
    assert!(
        exposed[0] > exposed[2],
        "expected red underlay, got {exposed:?}"
    );
    assert!(
        covered[2] > covered[0],
        "expected blue fill, got {covered:?}"
    );
}

#[cfg(test)]
fn read_row(gpu: &RenderState, target: &Target, y: u32) -> Vec<u8> {
    let [width, _] = target.size;
    let row = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(width) * 4,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut src = target.color.texture().as_image_copy();
    src.origin.y = y;
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        src,
        wgpu::TexelCopyBufferInfo {
            buffer: &row,
            layout: Default::default(),
        },
        wgpu::Extent3d {
            width,
            ..Default::default()
        },
    );
    gpu.queue.submit([encoder.finish()]);
    row.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
    let pixels = row.slice(..).get_mapped_range();
    pixels.to_vec()
}

#[test]
fn near_thread_occludes_later_thread_when_viewed_from_the_side() {
    let Some(gpu) = super::super::tests::preview_gpu() else {
        return;
    };
    let mut renderer = Renderer::new(&gpu);
    // Parallel threads with no physical crossing. At grazing angles their
    // silhouettes overlap, and orbiting 180 degrees swaps the nearer one.
    renderer.prepare(&gpu, 0.18, || Scene {
        bounds: Rect::from_center_size(Default::default(), Vec2::splat(2.0)),
        counts: vec![0, 1, 2],
        stitches: vec![
            Stitch {
                ends: [-1.0, -0.21, 1.0, -0.21],
                lift: [0.0; 3],
                color: [255, 0, 0, 255],
                source_thread: 0,
            },
            Stitch {
                ends: [0.0 - 1.0, 0.21, 1.0, 0.21],
                lift: [0.0; 3],
                color: [0, 0, 255, 255],
                source_thread: 1,
            },
        ],
    });
    for direction in [1.0, -1.0] {
        let (sin, cos) = 70_f32.to_radians().sin_cos();
        let view = View {
            focus: [0.0; 2],
            half_extent: [1.0; 2],
            right: [direction, 0.0],
            tilt: [sin, cos],
            cloth: [0.5; 3],
            radius: 0.18,
            light: [0.8, 0.0, 0.6],
            solo: u32::MAX,
            fabric: 0,
            finish: 0,
            _pad: [0; 2],
        };
        // Check each thread alone first to prove both cover this pixel.
        for (solo, red) in [(0, true), (1, false), (u32::MAX, direction > 0.0)] {
            renderer.draw(&gpu, Vec2::splat(32.0), View { solo, ..view }, 2);
            let target = renderer.target.as_ref().unwrap();
            // Midway between projected axes at the crown of both threads.
            let y = ((1.0 - view.radius * 0.71 * sin) * target.size[1] as f32 * 0.5) as u32;
            let pixels = read_row(&gpu, target, y);
            let center = target.size[0] as usize / 2 * 4;
            let rgb = &pixels[center..center + 3];
            assert!(
                if red {
                    rgb[0] > rgb[2]
                } else {
                    rgb[2] > rgb[0]
                },
                "orbit {direction}, solo {solo}, got {rgb:?}"
            );
        }
    }
}
