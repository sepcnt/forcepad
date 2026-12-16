//! One draw call per redraw. The only per-frame upload is sixteen floats.

use std::{error::Error, sync::Arc};

use forcepad::Delta;
use wgpu::{CurrentSurfaceTexture, SurfaceConfiguration};
use winit::window::Window;

pub fn title(bypass: bool) -> &'static str {
    if bypass {
        "forcepad | Space: smooth | Home: reset"
    } else {
        "forcepad | Space: direct | Home: reset"
    }
}

pub struct Canvas {
    pub window: Arc<Window>,
    instance: wgpu::Instance,
    surface: wgpu::Surface<'static>,
    config: SurfaceConfiguration,
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

impl Canvas {
    pub async fn new(window: Arc<Window>) -> Result<Self, Box<dyn Error>> {
        let instance = wgpu::Instance::default();
        let surface = instance.create_surface(window.clone())?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: Some(&surface),
                ..Default::default()
            })
            .await?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default())
            .await?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or("no compatible surface format")?;
        config.desired_maximum_frame_latency = 1;
        config.present_mode = wgpu::PresentMode::AutoVsync;
        surface.configure(&device, &config);

        let module = device.create_shader_module(wgpu::include_wgsl!("plate.wgsl"));
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("forcepad"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(config.format.into())],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gesture pose"),
            size: size_of::<[f32; 16]>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        Ok(Self {
            window,
            instance,
            surface,
            config,
            device,
            queue,
            pipeline,
            uniform,
            bind_group,
        })
    }

    pub fn paint(
        &mut self,
        plate: Delta,
        fingers: Delta,
        pressed: bool,
    ) -> Result<(), Box<dyn Error>> {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Ok(());
        }
        if (self.config.width, self.config.height) != (size.width, size.height) {
            self.config.width = size.width;
            self.config.height = size.height;
            self.surface.configure(&self.device, &self.config);
        }
        let frame = match self.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(frame) | CurrentSurfaceTexture::Suboptimal(frame) => {
                frame
            }
            CurrentSurfaceTexture::Occluded => return Ok(()),
            CurrentSurfaceTexture::Timeout => {
                self.window.request_redraw();
                return Ok(());
            }
            issue @ (CurrentSurfaceTexture::Outdated | CurrentSurfaceTexture::Lost) => {
                if matches!(issue, CurrentSurfaceTexture::Lost) {
                    self.surface = self.instance.create_surface(self.window.clone())?;
                }
                self.surface.configure(&self.device, &self.config);
                self.window.request_redraw();
                return Ok(());
            }
            CurrentSurfaceTexture::Validation => return Err("invalid surface frame".into()),
        };
        let width = size.width as f32;
        let height = size.height as f32;
        let (ps, pc) = (plate.rotation as f32).sin_cos();
        let (hs, hc) = (fingers.rotation as f32).sin_cos();
        let params = [
            width,
            height,
            (960.0 / width).max(640.0 / height),
            u8::from(self.config.format.has_srgb_suffix()) as f32,
            plate.translation.x as f32,
            plate.translation.y as f32,
            pc,
            ps,
            fingers.translation.x as f32,
            fingers.translation.y as f32,
            hc,
            hs,
            plate.scale as f32,
            54.0 * (fingers.scale.ln() as f32 * 1.5).tanh(),
            if pressed { 5.0 } else { 13.0 },
            0.0,
        ];
        self.queue.write_buffer(
            &self.uniform,
            0,
            params.map(f32::to_le_bytes).as_flattened(),
        );
        let view = frame.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Default::default(),
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        self.window.pre_present_notify();
        self.queue.present(frame);
        Ok(())
    }
}
