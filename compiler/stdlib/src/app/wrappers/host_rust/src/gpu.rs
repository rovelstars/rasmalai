use std::sync::{Arc, Mutex, OnceLock};

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, RawDisplayHandle, RawWindowHandle,
};
use vello::kurbo::{Affine, Rect as KurboRect};
use vello::peniko::{BlendMode, Blob, Color, Fill, ImageAlphaType, ImageData, ImageFormat};
use vello::{AaConfig, RenderParams, Renderer, RendererOptions};

pub struct GpuCore {
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub renderer: Mutex<Renderer>,
    pub blur: Mutex<Option<BlurPass>>,
}

static CORE: OnceLock<Option<GpuCore>> = OnceLock::new();

#[derive(Debug)]
struct RawDisplay(RawDisplayHandle);

unsafe impl Send for RawDisplay {}
unsafe impl Sync for RawDisplay {}

impl HasDisplayHandle for RawDisplay {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(unsafe { DisplayHandle::borrow_raw(self.0) })
    }
}

fn candidates(choice: i32) -> Vec<wgpu::Backends> {
    match choice {
        1 => vec![wgpu::Backends::VULKAN],
        2 => vec![wgpu::Backends::GL],
        _ => vec![wgpu::Backends::VULKAN, wgpu::Backends::GL],
    }
}

pub fn open_resources(
    choice: i32,
    handles: Option<(RawDisplayHandle, RawWindowHandle)>,
) -> Option<(GpuCore, Option<wgpu::Surface<'static>>)> {
    for backend in candidates(choice) {
        let mut descriptor = match handles {
            Some((display, _)) => {
                wgpu::InstanceDescriptor::new_with_display_handle(Box::new(RawDisplay(display)))
            }
            None => wgpu::InstanceDescriptor::new_without_display_handle(),
        };
        descriptor.backends = backend;
        let instance = wgpu::Instance::new(descriptor);
        let surface = handles.and_then(|(display, window)| {
            let created: Result<wgpu::Surface<'static>, _> = unsafe {
                instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(display),
                    raw_window_handle: window,
                })
            };
            created.ok()
        });
        if handles.is_some() && surface.is_none() {
            continue;
        }
        let adapter_options = wgpu::RequestAdapterOptions {
            compatible_surface: surface.as_ref(),
            ..Default::default()
        };
        let adapter = match pollster::block_on(instance.request_adapter(&adapter_options)) {
            Ok(adapter) => adapter,
            Err(_) => match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                force_fallback_adapter: true,
                ..adapter_options
            })) {
                Ok(adapter) => adapter,
                Err(_) => continue,
            },
        };
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            continue;
        };
        let Ok(renderer) = Renderer::new(
            &device,
            RendererOptions {
                antialiasing_support: vello::AaSupport::area_only(),
                ..Default::default()
            },
        ) else {
            continue;
        };
        return Some((
            GpuCore {
                adapter,
                device,
                queue,
                renderer: Mutex::new(renderer),
                blur: Mutex::new(None),
            },
            surface,
        ));
    }
    None
}

pub fn core(choice: i32) -> Option<&'static GpuCore> {
    CORE.get_or_init(|| open_resources(choice, None).map(|(core, _)| core))
        .as_ref()
}

pub fn make_target(
    device: &wgpu::Device,
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::TextureView) {
    make_target_format(device, width, height, wgpu::TextureFormat::Rgba8Unorm)
}

pub fn make_target_format(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("host target"),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

const BLUR_SHADER: &str = r#"
struct BlurUniforms {
    direction: vec2<f32>,
    sigma: f32,
    radius: f32,
};

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var source_sampler: sampler;
@group(0) @binding(2) var<uniform> uniforms: BlurUniforms;

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32) -> @builtin(position) vec4<f32> {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0)
    );
    return vec4<f32>(positions[vertex], 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let dimensions = textureDimensions(source);
    let size = vec2<f32>(f32(dimensions.x), f32(dimensions.y));
    let uv = position.xy / size;
    let sigma = max(uniforms.sigma, 0.0001);
    let radius = i32(uniforms.radius);
    let scale = 1.0 / (2.0 * sigma * sigma);
    var total = vec4<f32>(0.0);
    var weight_total = 0.0;
    for (var offset: i32 = -radius; offset <= radius; offset = offset + 1) {
        let x = f32(offset);
        let weight = exp(-x * x * scale);
        let sample_uv = uv + uniforms.direction * x / size;
        total = total + textureSample(source, source_sampler, sample_uv) * weight;
        weight_total = weight_total + weight;
    }
    return total / weight_total;
}
"#;

pub(crate) struct BlurPass {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
}

impl BlurPass {
    fn new(device: &wgpu::Device) -> Option<Self> {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blur shader"),
            source: wgpu::ShaderSource::Wgsl(BLUR_SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blur bind group layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blur pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blur pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("blur sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        Some(Self {
            layout,
            pipeline,
            sampler,
        })
    }

    fn apply(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        source: &wgpu::TextureView,
        target: &wgpu::TextureView,
        direction: [f32; 2],
        sigma: f32,
        radius: u32,
    ) {
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("blur uniform"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut bytes = [0u8; 16];
        bytes[0..4].copy_from_slice(&direction[0].to_le_bytes());
        bytes[4..8].copy_from_slice(&direction[1].to_le_bytes());
        bytes[8..12].copy_from_slice(&sigma.to_le_bytes());
        bytes[12..16].copy_from_slice(&(radius as f32).to_le_bytes());
        queue.write_buffer(&uniform, 0, &bytes);
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blur bind group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: uniform.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("blur encoder"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("blur pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit(Some(encoder.finish()));
    }
}

fn blur_texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    label: &'static str,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

fn unregister_images(core: &GpuCore, images: &[ImageData]) {
    if images.is_empty() {
        return;
    }
    if let Ok(mut renderer) = core.renderer.lock() {
        for image in images {
            renderer.override_image(image, None);
        }
    }
}

fn trace(message: &str) {
    if std::env::var_os("RNX_TRACE").is_some() {
        eprintln!("{message}");
    }
}

fn render_blur_body(
    core: &GpuCore,
    commands: &[scene::Command],
    spec: &scene::BlurSpec,
    width: u32,
    height: u32,
) -> Option<ImageData> {
    let body = commands.get(spec.start..spec.end)?;
    let nested = scene::collect_blurs(body, spec.transform);
    let mut nested_images = Vec::with_capacity(nested.len());
    for nested_spec in &nested {
        match render_blur_body(core, body, nested_spec, width, height) {
            Some(image) => nested_images.push(image),
            None => {
                unregister_images(core, &nested_images);
                return None;
            }
        }
    }

    let body_scene = scene::to_gpu_images(body, spec.transform, &nested_images);
    let mut clipped = vello::Scene::new();
    clipped.push_layer(
        Fill::NonZero,
        BlendMode::default(),
        1.0,
        spec.transform,
        &KurboRect::new(spec.x, spec.y, spec.x + spec.w, spec.y + spec.h),
    );
    clipped.append(&body_scene, None);
    clipped.pop_layer();

    let (source_texture, source_view) = blur_texture(&core.device, width, height, "blur source");
    let (target_texture, target_view) = blur_texture(&core.device, width, height, "blur target");
    let rendered = match core.renderer.lock() {
        Ok(mut renderer) => {
            let params = RenderParams {
                base_color: Color::TRANSPARENT,
                width: width.max(1),
                height: height.max(1),
                antialiasing_method: AaConfig::Area,
            };
            renderer
                .render_to_texture(&core.device, &core.queue, &clipped, &source_view, &params)
                .is_ok()
        }
        Err(_) => false,
    };
    unregister_images(core, &nested_images);
    if !rendered {
        trace("blur: body render failed, painting unblurred");
        return None;
    }

    let sigma = if spec.sigma.is_finite() {
        spec.sigma.max(0.0)
    } else {
        0.0
    };
    if sigma > 0.0 {
        let radius = (3.0 * sigma).ceil().clamp(1.0, 48.0) as u32;
        let mut slot = match core.blur.lock() {
            Ok(slot) => slot,
            Err(_) => return None,
        };
        if slot.is_none() {
            *slot = BlurPass::new(&core.device);
        }
        let Some(pass) = slot.as_ref() else {
            trace("blur: pipeline unavailable, painting unblurred");
            return None;
        };
        pass.apply(
            &core.device,
            &core.queue,
            &source_view,
            &target_view,
            [1.0, 0.0],
            sigma as f32,
            radius,
        );
        pass.apply(
            &core.device,
            &core.queue,
            &target_view,
            &source_view,
            [0.0, 1.0],
            sigma as f32,
            radius,
        );
    }

    let image = ImageData {
        data: Blob::new(Arc::new(&[])),
        format: ImageFormat::Rgba8,
        alpha_type: ImageAlphaType::AlphaPremultiplied,
        width: width.max(1),
        height: height.max(1),
    };
    let mut renderer = core.renderer.lock().ok()?;
    renderer.override_image(
        &image,
        Some(wgpu::TexelCopyTextureInfoBase {
            texture: source_texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        }),
    );
    drop(renderer);
    drop(target_texture);
    Some(image)
}

pub fn render_scene(
    core: &GpuCore,
    scene: &vello::Scene,
    target: &wgpu::TextureView,
    width: u32,
    height: u32,
) -> Result<(), i32> {
    let params = RenderParams {
        base_color: Color::TRANSPARENT,
        width: width.max(1),
        height: height.max(1),
        antialiasing_method: AaConfig::Area,
    };
    let mut renderer = core.renderer.lock().map_err(|_| -5)?;
    renderer
        .render_to_texture(&core.device, &core.queue, scene, target, &params)
        .map_err(|_| -5)
}

pub fn render_commands(
    core: &GpuCore,
    commands: &[scene::Command],
    target: &wgpu::TextureView,
    width: u32,
    height: u32,
    start: Affine,
) -> Result<(), i32> {
    let specs = scene::collect_blurs(commands, start);
    if specs.is_empty() {
        let scene = scene::to_gpu_transformed(commands, start);
        return render_scene(core, &scene, target, width, height);
    }

    let mut images = Vec::with_capacity(specs.len());
    for spec in &specs {
        match render_blur_body(core, commands, spec, width, height) {
            Some(image) => images.push(image),
            None => {
                unregister_images(core, &images);
                trace("blur: falling back to unblurred scene");
                let scene = scene::to_gpu_transformed(commands, start);
                return render_scene(core, &scene, target, width, height);
            }
        }
    }
    let scene = scene::to_gpu_images(commands, start, &images);
    let result = render_scene(core, &scene, target, width, height);
    unregister_images(core, &images);
    result
}

pub struct Surface {
    pub config: wgpu::SurfaceConfiguration,
    pub target: wgpu::Texture,
    pub target_view: wgpu::TextureView,
}

impl Surface {
    pub fn configure(
        surface: &wgpu::Surface<'static>,
        device: &wgpu::Device,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
    ) -> Option<Self> {
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST,
            format,
            width: width.max(1),
            height: height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            color_space: wgpu::SurfaceColorSpace::Auto,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(device, &config);
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("host frame target"),
            size: wgpu::Extent3d {
                width: width.max(1),
                height: height.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let target_view = target.create_view(&wgpu::TextureViewDescriptor::default());
        Some(Self {
            config,
            target,
            target_view,
        })
    }
}

pub fn readback(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    w: u32,
    h: u32,
    out: &mut [u8],
) -> i32 {
    let unpadded = w * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded = unpadded.div_ceil(align) * align;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (padded as u64) * (h as u64),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(Some(encoder.finish()));

    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    if device.poll(wgpu::PollType::wait_indefinitely()).is_err() {
        return -7;
    }
    if rx.recv().is_err() {
        return -8;
    }
    let data = match slice.get_mapped_range() {
        Ok(d) => d,
        Err(_) => return -9,
    };
    let need = (w * h * 4) as usize;
    if out.len() < need {
        drop(data);
        buffer.unmap();
        return -10;
    }
    for row in 0..h as usize {
        let src = &data[row * padded as usize..row * padded as usize + unpadded as usize];
        let at = row * unpadded as usize;
        out[at..at + unpadded as usize].copy_from_slice(src);
    }
    drop(data);
    buffer.unmap();
    0
}
