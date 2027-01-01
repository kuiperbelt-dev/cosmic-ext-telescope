//! A picture that comes as video planes: one texture a plane, converted to red, green and blue by
//! the graphics card. BT.709, full range, neutral chroma 128 of 255.

use cosmic::iced::wgpu;
use telescope_session::{Layout, Tile};

/// Neutral chroma is 128 in 8 bits, which a unorm texture reads as 128/255.
const SHADER: &str = r"
struct How {
    arrangement: u32,
    to_linear: u32,
}

@group(0) @binding(0) var first: texture_2d<f32>;
@group(0) @binding(1) var second: texture_2d<f32>;
@group(0) @binding(2) var third: texture_2d<f32>;
@group(0) @binding(3) var smoothing: sampler;
@group(0) @binding(4) var<uniform> how: How;

struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) at: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> Out {
    let at = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return Out(vec4<f32>(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.0, 1.0), at);
}

@fragment
fn fs_main(in: Out) -> @location(0) vec4<f32> {
    let a = textureSample(first, smoothing, in.at);
    let b = textureSample(second, smoothing, in.at);
    let c = textureSample(third, smoothing, in.at);
    var yuv = vec3<f32>(a.r, b.r, c.r);
    if how.arrangement == 1u {
        yuv = vec3<f32>(a.r, b.r, b.g);
    } else if how.arrangement == 2u {
        yuv = vec3<f32>(a.b, a.g, a.r);
    }
    let y = yuv.x;
    let cb = yuv.y - 128.0 / 255.0;
    let cr = yuv.z - 128.0 / 255.0;
    var rgb = clamp(
        vec3<f32>(y + 1.5748 * cr, y - 0.187324 * cb - 0.468124 * cr, y + 1.8556 * cb),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
    // A target that encodes what it is given gets it decoded, so the values stay as sent.
    if how.to_linear == 1u {
        let low = rgb / 12.92;
        let high = pow((rgb + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
        rgb = select(high, low, rgb <= vec3<f32>(0.04045));
    }
    return vec4<f32>(rgb, 1.0);
}
";

pub struct Drawer {
    pub pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    encodes: bool,
}

/// What a set of textures was made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub size: (u32, u32),
    layout: Layout,
    /// Each plane's texture, in texels; (0, 0) past the last.
    planes: [(u32, u32); 3],
}

impl Shape {
    /// The shape for a picture of `size` whose tiles look like `tile`.
    pub fn of(size: (u32, u32), tile: &Tile) -> Option<Shape> {
        let luma = tile.planes.plane(0)?;
        if luma.height == 0 {
            return None;
        }
        let mut planes = [(0, 0); 3];
        for (i, plane) in planes.iter_mut().enumerate() {
            if let Some(found) = tile.planes.plane(i) {
                let height =
                    (u64::from(size.1) * u64::from(found.height)).div_ceil(u64::from(luma.height));
                *plane = (found.width, u32::try_from(height).ok()?);
            }
        }
        Some(Shape {
            size,
            layout: tile.planes.layout(),
            planes,
        })
    }

    pub fn fits(&self, limit: u32) -> bool {
        self.planes.iter().all(|p| p.0 <= limit && p.1 <= limit)
    }

    fn texel(&self, i: usize) -> u32 {
        match (self.layout, i) {
            (Layout::Vuyx, _) => 4,
            (Layout::SemiPlanar, 1) => 2,
            _ => 1,
        }
    }
}

pub struct Textures {
    pub shape: Shape,
    textures: Vec<wgpu::Texture>,
    pub nearest: wgpu::BindGroup,
    pub linear: wgpu::BindGroup,
}

impl Drawer {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("telescope planes"),
            entries: &[
                texture(0),
                texture(1),
                texture(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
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
            label: Some("telescope planes"),
            bind_group_layouts: &[&layout],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("telescope planes"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("telescope planes"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                targets: &[Some(format.into())],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            layout,
            encodes: format.is_srgb(),
        }
    }

    /// Textures that show black until tiles are written to them.
    pub fn create(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        shape: Shape,
        samplers: &[wgpu::Sampler; 2],
    ) -> Textures {
        let textures: Vec<wgpu::Texture> = shape
            .planes
            .iter()
            .enumerate()
            .take_while(|(_, size)| size.0 > 0 && size.1 > 0)
            .map(|(i, &(width, height))| {
                let (format, black): (_, &[u8]) = match (shape.layout, i) {
                    (Layout::Vuyx, _) => (wgpu::TextureFormat::Rgba8Unorm, &[128, 128, 0, 255]),
                    (_, 0) => (wgpu::TextureFormat::R8Unorm, &[0]),
                    (Layout::SemiPlanar, _) => (wgpu::TextureFormat::Rg8Unorm, &[128, 128]),
                    _ => (wgpu::TextureFormat::R8Unorm, &[128]),
                };
                let extent = wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                };
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("telescope plane"),
                    size: extent,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                queue.write_texture(
                    texture.as_image_copy(),
                    &black.repeat(width as usize * height as usize),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(width * black.len() as u32),
                        rows_per_image: None,
                    },
                    extent,
                );
                texture
            })
            .collect();
        let layout = match shape.layout {
            Layout::Planar => 0u32,
            Layout::SemiPlanar => 1,
            Layout::Vuyx => 2,
        };
        let how = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("telescope planes"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut values = [0u8; 16];
        values[..4].copy_from_slice(&layout.to_le_bytes());
        values[4..8].copy_from_slice(&u32::from(self.encodes).to_le_bytes());
        queue.write_buffer(&how, 0, &values);
        let views: Vec<_> = textures
            .iter()
            .map(|t| t.create_view(&Default::default()))
            .collect();
        let group = |sampler| {
            // A layout of fewer planes binds its last one again; the shader does not read it.
            let view =
                |i: usize| wgpu::BindingResource::TextureView(&views[i.min(views.len() - 1)]);
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("telescope planes"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: view(0),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: view(1),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: view(2),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: how.as_entire_binding(),
                    },
                ],
            })
        };
        Textures {
            nearest: group(&samplers[0]),
            linear: group(&samplers[1]),
            shape,
            textures,
        }
    }
}

impl Textures {
    /// Writes one tile from the decoder's memory, and returns how many bytes went.
    pub fn upload(&self, queue: &wgpu::Queue, tile: &Tile) -> u64 {
        // Tiles of another decoder may lie differently until each has a new picture.
        let Some(luma) = tile
            .planes
            .plane(0)
            .filter(|_| tile.planes.layout() == self.shape.layout)
        else {
            return 0;
        };
        let mut uploaded = 0;
        for (i, texture) in self.textures.iter().enumerate() {
            let Some(plane) = tile.planes.plane(i) else {
                continue;
            };
            let (width, height) = self.shape.planes[i];
            let top = u64::from(tile.y) * u64::from(plane.height) / u64::from(luma.height.max(1));
            let Ok(top) = u32::try_from(top) else {
                continue;
            };
            let row = width * self.shape.texel(i);
            if plane.width != width || plane.stride < row || top >= height {
                continue;
            }
            let rows = plane.height.min(height - top);
            let length = (rows.saturating_sub(1)) as usize * plane.stride as usize + row as usize;
            let Some(data) = plane.data.get(..length).filter(|_| rows > 0) else {
                continue;
            };
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: 0, y: top, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(plane.stride),
                    rows_per_image: None,
                },
                wgpu::Extent3d {
                    width,
                    height: rows,
                    depth_or_array_layers: 1,
                },
            );
            uploaded += u64::from(row) * u64::from(rows);
        }
        uploaded
    }
}
