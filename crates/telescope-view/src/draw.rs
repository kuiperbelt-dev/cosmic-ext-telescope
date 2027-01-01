//! The picture on the graphics card: one texture, or one a plane for video. Only what changed is
//! uploaded.

use crate::geometry::{self, Area, Mode};
use crate::numbers::Numbers;
use crate::planes;
use cosmic::iced::Rectangle;
use cosmic::iced::wgpu;
use cosmic::iced::widget::shader::{self, Viewport};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Instant;
use telescope_session::Screen;

/// What the drawing and the event handling both need to know.
#[derive(Default)]
pub struct Drawn {
    /// Screen pixels per logical unit, as last drawn; 0 before the first time.
    pub scale: f32,
    pub numbers: Numbers,
}

pub struct Frame {
    /// Lives as long as the view; the key of its texture.
    pub token: Arc<()>,
    pub screen: Screen,
    pub mode: Mode,
    pub drawn: Arc<Mutex<Drawn>>,
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Frame")
    }
}

enum Pixels {
    Rgbx {
        texture: wgpu::Texture,
        nearest: wgpu::BindGroup,
        linear: wgpu::BindGroup,
    },
    Planes(planes::Textures),
}

struct Picture {
    alive: Weak<()>,
    pixels: Pixels,
    size: (u32, u32),
    /// Where to draw it, in screen pixels, and whether to smooth it.
    place: Area,
    smooth: bool,
}

pub struct Pipeline {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    samplers: [wgpu::Sampler; 2],
    format: wgpu::TextureFormat,
    planes: planes::Drawer,
    pictures: HashMap<usize, Picture>,
}

const SHADER: &str = r"
@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var smoothing: sampler;

struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) at: vec2<f32>,
}

@vertex
fn vertex(@builtin(vertex_index) i: u32) -> Out {
    // One triangle that covers the viewport.
    let at = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return Out(vec4<f32>(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.0, 1.0), at);
}

@fragment
fn fragment(in: Out) -> @location(0) vec4<f32> {
    return vec4<f32>(textureSample(picture, smoothing, in.at).rgb, 1.0);
}
";

impl shader::Pipeline for Pipeline {
    fn new(device: &wgpu::Device, _queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("telescope picture"),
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
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("telescope picture"),
            bind_group_layouts: &[&layout],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("telescope picture"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("telescope picture"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vertex"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fragment"),
                targets: &[Some(format.into())],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = |filter| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: filter,
                min_filter: filter,
                ..Default::default()
            })
        };
        Self {
            pipeline,
            layout,
            samplers: [
                sampler(wgpu::FilterMode::Nearest),
                sampler(wgpu::FilterMode::Linear),
            ],
            format,
            planes: planes::Drawer::new(device, format),
            pictures: HashMap::new(),
        }
    }

    fn trim(&mut self) {
        self.pictures.retain(|_, p| p.alive.strong_count() > 0);
    }
}

impl Pipeline {
    fn create(&self, device: &wgpu::Device, size: (u32, u32), alive: Weak<()>) -> Picture {
        // Sampled and written back in the same color space, so that the pixels stay as sent.
        let format = if self.format.is_srgb() {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("telescope picture"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let group = |sampler| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("telescope picture"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            })
        };
        let pixels = Pixels::Rgbx {
            nearest: group(&self.samplers[0]),
            linear: group(&self.samplers[1]),
            texture,
        };
        Picture::new(alive, pixels, size)
    }
}

impl Picture {
    fn new(alive: Weak<()>, pixels: Pixels, size: (u32, u32)) -> Self {
        Picture {
            alive,
            pixels,
            size,
            place: Area {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
            },
            smooth: false,
        }
    }
}

impl Frame {
    /// Uploads what changed of a picture of pixels. False when there is none to show.
    fn upload_rgbx(
        &self,
        pipeline: &mut Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: (u32, u32),
        key: usize,
        numbers: &mut Numbers,
    ) -> bool {
        let mut screen = self.screen.lock();
        let bytes = size.0 as usize * size.1 as usize * 4;
        if (screen.width, screen.height) != size || screen.rgbx.len() < bytes {
            return false;
        }
        let new = pipeline
            .pictures
            .get(&key)
            .is_none_or(|p| p.size != size || !matches!(p.pixels, Pixels::Rgbx { .. }));
        if new {
            let picture = pipeline.create(device, size, Arc::downgrade(&self.token));
            pipeline.pictures.insert(key, picture);
        }
        let Some(Pixels::Rgbx { texture, .. }) = pipeline.pictures.get(&key).map(|p| &p.pixels)
        else {
            return false;
        };

        let mut changed = std::mem::take(&mut screen.changed);
        if new {
            changed = vec![telescope_session::Rect {
                x: 0,
                y: 0,
                width: size.0,
                height: size.1,
            }];
        }
        if !changed.is_empty() {
            let started = Instant::now();
            let mut uploaded = 0;
            for rect in &changed {
                let (x, y) = (rect.x.min(size.0), rect.y.min(size.1));
                let width = rect.width.min(size.0 - x);
                let height = rect.height.min(size.1 - y);
                if width == 0 || height == 0 {
                    continue;
                }
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d { x, y, z: 0 },
                        aspect: wgpu::TextureAspect::All,
                    },
                    &screen.rgbx[..bytes],
                    wgpu::TexelCopyBufferLayout {
                        offset: u64::from(y * size.0 + x) * 4,
                        bytes_per_row: Some(size.0 * 4),
                        rows_per_image: Some(height),
                    },
                    wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                );
                uploaded += u64::from(width) * u64::from(height) * 4;
            }
            numbers.upload(started, uploaded);
        }
        true
    }

    /// The same for a picture of planes. The tiles are shared with the session, so the picture is
    /// not locked while they are uploaded.
    fn upload_planes(
        &self,
        pipeline: &mut Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: (u32, u32),
        key: usize,
        numbers: &mut Numbers,
    ) -> bool {
        let mut screen = self.screen.lock();
        if (screen.width, screen.height) != size {
            return false;
        }
        let Some(shape) = screen
            .tiles
            .iter()
            .flatten()
            .next()
            .and_then(|tile| planes::Shape::of(size, tile))
        else {
            return false;
        };
        if !shape.fits(device.limits().max_texture_dimension_2d) {
            return false;
        }
        let new = pipeline
            .pictures
            .get(&key)
            .is_none_or(|p| !matches!(&p.pixels, Pixels::Planes(t) if t.shape == shape));
        let changed = std::mem::take(&mut screen.changed);
        let tiles: Vec<telescope_session::Tile> = screen
            .tiles
            .iter()
            .flatten()
            .filter(|tile| {
                let bottom = tile.y.saturating_add(tile.height());
                new || changed
                    .iter()
                    .any(|r| r.y < bottom && tile.y < r.y.saturating_add(r.height))
            })
            .cloned()
            .collect();
        drop(screen);
        if new {
            let textures = pipeline
                .planes
                .create(device, queue, shape, &pipeline.samplers);
            let picture = Picture::new(Arc::downgrade(&self.token), Pixels::Planes(textures), size);
            pipeline.pictures.insert(key, picture);
        }
        let Some(Pixels::Planes(textures)) = pipeline.pictures.get(&key).map(|p| &p.pixels) else {
            return false;
        };
        if !tiles.is_empty() {
            let started = Instant::now();
            let uploaded = tiles.iter().map(|t| textures.upload(queue, t)).sum();
            numbers.upload(started, uploaded);
        }
        true
    }
}

impl shader::Primitive for Frame {
    type Pipeline = Pipeline;

    fn prepare(
        &self,
        pipeline: &mut Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &Viewport,
    ) {
        let key = Arc::as_ptr(&self.token) as usize;
        let mut drawn = self.drawn.lock().unwrap_or_else(PoisonError::into_inner);
        drawn.scale = viewport.scale_factor() as f32;

        let size = {
            let screen = self.screen.lock();
            (screen.width, screen.height)
        };
        let limit = device.limits().max_texture_dimension_2d;
        let fits = size.0 > 0 && size.1 > 0 && size.0 <= limit && size.1 <= limit;
        let shown = if !fits {
            false
        } else if self.screen.lock().tiles.is_empty() {
            self.upload_rgbx(pipeline, device, queue, size, key, &mut drawn.numbers)
        } else {
            self.upload_planes(pipeline, device, queue, size, key, &mut drawn.numbers)
        };
        if !shown {
            pipeline.pictures.remove(&key);
            return;
        }
        let Some(picture) = pipeline.pictures.get_mut(&key) else {
            return;
        };

        let scale = viewport.scale_factor() as f32;
        let bounds = Area {
            x: bounds.x,
            y: bounds.y,
            width: bounds.width,
            height: bounds.height,
        };
        picture.place = geometry::place(self.mode, bounds, scale, size);
        picture.smooth = self.mode == Mode::Fit;
    }

    fn draw(&self, pipeline: &Pipeline, pass: &mut wgpu::RenderPass<'_>) -> bool {
        if let Some(picture) = pipeline.pictures.get(&(Arc::as_ptr(&self.token) as usize)) {
            let p = picture.place;
            // The exact screen pixels, not the widget's bounds, which can fall between pixels.
            pass.set_viewport(p.x, p.y, p.width, p.height, 0.0, 1.0);
            let (with, nearest, linear) = match &picture.pixels {
                Pixels::Rgbx {
                    nearest, linear, ..
                } => (&pipeline.pipeline, nearest, linear),
                Pixels::Planes(t) => (&pipeline.planes.pipeline, &t.nearest, &t.linear),
            };
            pass.set_pipeline(with);
            let group = if picture.smooth { linear } else { nearest };
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        }
        true
    }
}
