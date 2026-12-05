use super::{AlphaImage, IMAGE_ALPHA_KIND, LIBRARY_ALPHA_KIND};
use super::{
    Arc, BTreeMap, BrushAlpha, BrushInput, Bvh, EyeDepth, GpuBrushStroke, GpuStencil, ImageRes, Mat4, Parameters, SpareAlpha, TILE, Tiles, Visibility, Weak,
    clear_tiles, extent, gpu_stencil, storage, texture,
};

pub(crate) struct BrushPipeline {
    pub(super) shader: wgpu::ShaderModule,
    pub(super) layout: wgpu::PipelineLayout,
    pub(super) pipelines: BTreeMap<u32, wgpu::ComputePipeline>,
    pub(super) rays: Option<(Weak<Bvh>, wgpu::Buffer, wgpu::Buffer)>,
    pub(super) depth: Option<(Weak<EyeDepth>, wgpu::TextureView)>,
    pub(super) stencil_image: Option<(Weak<ImageRes>, wgpu::TextureView)>,
    pub(super) library_tip: Option<(Weak<AlphaImage>, wgpu::TextureView)>,
    pub(super) image_tip: Option<(Weak<ImageRes>, wgpu::TextureView)>,
    pub(super) blank_tip: wgpu::TextureView,
    pub(super) projection_readback: Option<wgpu::ComputePipeline>,
    pub(super) spare_alpha: SpareAlpha,
}

impl BrushPipeline {
    pub(crate) fn clear_visibility(&mut self) {
        self.rays = None;
        self.depth = None;
        self.stencil_image = None;
    }

    pub fn new(device: &wgpu::Device) -> Self {
        use crate::gpu_trace::{entry, storage};
        let texture_entry = |binding, sample_type| {
            entry(binding, wgpu::BindingType::Texture { sample_type, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false })
        };
        let inputs = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tc_brush_inputs"),
            entries: &[
                entry(0, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }),
                storage(1, true),
                storage(2, true),
                texture_entry(3, wgpu::TextureSampleType::Uint),
                storage(4, true),
                texture_entry(5, wgpu::TextureSampleType::Uint),
                texture_entry(6, wgpu::TextureSampleType::Float { filterable: false }),
                storage(7, true),
                storage(8, true),
                storage(9, false),
                texture_entry(10, wgpu::TextureSampleType::Float { filterable: false }),
            ],
        });
        let layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("tc_brush"), bind_group_layouts: &[Some(&inputs)], immediate_size: 0 });
        let source = concat!(include_str!("../shaders/rays.wgsl"), "\n", include_str!("../shaders/noise.wgsl"), "\n", include_str!("../shaders/brush.wgsl"));
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("tc_brush"), source: wgpu::ShaderSource::Wgsl(source.into()) });
        let blank_tip = texture(device, [1, 1], wgpu::TextureFormat::R32Float).create_view(&Default::default());
        Self {
            shader,
            layout,
            pipelines: BTreeMap::new(),
            rays: None,
            depth: None,
            stencil_image: None,
            library_tip: None,
            image_tip: None,
            blank_tip,
            projection_readback: None,
            spare_alpha: SpareAlpha::default(),
        }
    }

    pub(super) fn pipeline(&mut self, device: &wgpu::Device, alpha_kind: u32) -> wgpu::ComputePipeline {
        // Specialize by shape so the simple brushes keep their smaller GPU kernels
        self.pipelines
            .entry(alpha_kind)
            .or_insert_with(|| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("tc_brush"),
                    layout: Some(&self.layout),
                    module: &self.shader,
                    entry_point: Some("brush"),
                    compilation_options: wgpu::PipelineCompilationOptions { constants: &[("alpha_kind", f64::from(alpha_kind))], ..Default::default() },
                    cache: None,
                })
            })
            .clone()
    }

    fn library_tip(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, alpha: &Arc<AlphaImage>) -> wgpu::TextureView {
        let key = Arc::downgrade(alpha);
        if let Some((previous, view)) = &self.library_tip
            && previous.ptr_eq(&key)
        {
            return view.clone();
        }

        let base = texturecraft_paint::alphas::BASE as u32;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("tc_brush_library_tip"),
            size: extent(base, base),
            mip_level_count: alpha.levels() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (level, (side, pixels)) in alpha.mip_pixels().enumerate() {
            let destination = wgpu::TexelCopyTextureInfo { mip_level: level as u32, ..texture.as_image_copy() };
            let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(side * size_of::<f32>() as u32), rows_per_image: None };
            queue.write_texture(destination, bytemuck::cast_slice(pixels), layout, extent(side, side));
        }
        let view = texture.create_view(&Default::default());
        self.library_tip = Some((key, view.clone()));
        view
    }

    fn brush_tip(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, input: &BrushInput) -> Result<(wgpu::TextureView, u32), String> {
        if let Some(image) = &input.alpha_image {
            let key = Arc::downgrade(image);
            if let Some((previous, view)) = &self.image_tip
                && previous.ptr_eq(&key)
            {
                return Ok((view.clone(), IMAGE_ALPHA_KIND));
            }

            let view = gpu_stencil::upload_image(device, queue, image).map_err(|_| "The brush alpha exceeds the adapter's texture layout limits.")?;
            self.image_tip = Some((key, view.clone()));
            return Ok((view, IMAGE_ALPHA_KIND));
        }

        if let Some(alpha) = input.settings.library_alpha_image() {
            return Ok((self.library_tip(device, queue, &alpha), LIBRARY_ALPHA_KIND));
        }

        let kind = match input.settings.alpha {
            BrushAlpha::Round => 0,
            BrushAlpha::Square => 1,
            BrushAlpha::Spray => 2,
            BrushAlpha::Grunge => 3,
            BrushAlpha::Cloud => 4,
            BrushAlpha::Star => 5,
            BrushAlpha::Streaks => 6,
        };
        Ok((self.blank_tip.clone(), kind))
    }

    pub(super) fn visibility(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, input: &BrushInput) -> Result<Visibility, String> {
        let key = Arc::downgrade(&input.bvh);
        if self.rays.as_ref().is_none_or(|(last, ..)| !last.ptr_eq(&key)) {
            let (nodes, triangles) = crate::gpu_trace::bvh_rows(&input.bvh, (0, 0), |_| ([0; 3], [0; 4]));
            let bytes = (nodes.len().max(triangles.len()) * 16) as u64;
            if bytes > device.limits().max_storage_buffer_binding_size.min(device.limits().max_buffer_size) {
                return Err("mesh visibility buffers exceed this adapter's limits".into());
            }

            self.rays = Some((key, storage(device, "tc_brush_nodes", &nodes), storage(device, "tc_brush_triangles", &triangles)));
        }
        let (_, nodes, triangles) = self.rays.as_ref().ok_or("brush meshes are missing")?;
        let depth = if let Some(depth) = &input.depth {
            let key = Arc::downgrade(depth);
            if self.depth.as_ref().is_none_or(|(last, _)| !last.ptr_eq(&key)) {
                let surface = texture(device, [depth.width, depth.height], wgpu::TextureFormat::R32Float);
                queue.write_texture(
                    surface.as_image_copy(),
                    bytemuck::cast_slice(&depth.dist),
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(depth.width * 4), rows_per_image: None },
                    extent(depth.width, depth.height),
                );
                self.depth = Some((key, surface.create_view(&Default::default())));
            }
            self.depth.as_ref().ok_or("brush depth is missing")?.1.clone()
        } else {
            texture(device, [1, 1], wgpu::TextureFormat::R32Float).create_view(&Default::default())
        };
        Ok(Visibility { nodes: nodes.clone(), triangles: triangles.clone(), depth })
    }

    pub fn begin(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        input: BrushInput,
        surface: (wgpu::TextureView, wgpu::Buffer),
    ) -> Result<GpuBrushStroke, String> {
        let size = [input.uv.width, input.uv.height];
        if size.into_iter().any(|edge| !edge.is_multiple_of(TILE) || edge > device.limits().max_texture_dimension_2d) {
            return Err("unsupported GPU brush texture size".into());
        }

        if input.limit.as_ref().is_some_and(|(mask, _)| [mask.width(), mask.height()] != size || mask.comps() != 1) {
            return Err("The quick mask does not match the GPU brush texture size.".into());
        }

        let visibility = self.visibility(device, queue, &input)?;
        let spare = self.spare_alpha.lock().ok().and_then(|mut spare| spare.take());
        let alpha = match spare {
            Some((alpha, written)) if [alpha.width(), alpha.height()] == size => {
                clear_tiles(queue, &alpha, &written);
                alpha
            }
            _ => texture(device, size, wgpu::TextureFormat::R16Uint),
        };
        let view = alpha.create_view(&Default::default());
        let (lo, hi) = input.mesh.bounds();
        let center = (lo + hi) * 0.5;
        let radius = (hi - lo).length().mul_add(0.5, 0.0).max(1e-4);
        self.stencil_image.take_if(|(source, _)| source.strong_count() == 0);
        self.image_tip.take_if(|(source, _)| source.strong_count() == 0);
        self.library_tip.take_if(|(source, _)| source.strong_count() == 0);
        let projection = if let Some(stencil) = &input.stencil {
            let key = Arc::downgrade(&stencil.image);
            if self.stencil_image.as_ref().is_none_or(|(previous, _)| !previous.ptr_eq(&key)) {
                self.stencil_image = None;
                self.stencil_image = Some((key, gpu_stencil::upload_image(device, queue, &stencil.image)?));
            }
            let (_, image) = self.stencil_image.as_ref().ok_or("projection image missing")?;
            let stencil = GpuStencil::new(device, image.clone(), stencil, center, radius);
            let readback = self.projection_readback.get_or_insert_with(|| gpu_stencil::readback_pipeline(device)).clone();
            Some((stencil, readback))
        } else {
            None
        };
        let settings = &input.settings;
        let (tip, kind) = self.brush_tip(device, queue, &input)?;
        let pipeline = self.pipeline(device, kind);
        let (sin, cos) = settings.alpha_params.rotation.to_radians().sin_cos();
        let mut params = Parameters {
            camera: Mat4::IDENTITY.to_cols_array_2d(),
            eye: [0.0; 4],
            view_scale: [0.0, settings.angle_fade.1.to_radians().cos(), settings.angle_fade.0.to_radians().cos(), 0.0],
            mesh: center.extend(radius).to_array(),
            ortho: [0.0; 4],
            shape: [settings.alpha_params.size_x, settings.alpha_params.size_y, settings.alpha_params.roundness, settings.alpha_params.contrast],
            alpha_rotation: [sin, cos, 0.0, 0.0],
            flags: [
                0,
                u32::from(settings.backface_culling),
                u32::from(settings.alpha_params.invert),
                input.limit.as_ref().map_or(0, |(_, invert)| 1 + u32::from(*invert)),
            ],
            stamp_blending: settings.stamp_blending as u32,
            padding: [0; 3],
        };
        if let Some(depth) = &input.depth {
            params.camera = depth.view_proj.to_cols_array_2d();
            params.eye = depth.eye.extend(depth.bias).to_array();
            params.view_scale[0] = (depth.height as f32 * depth.view_proj.row(1).truncate().length()).max(f32::EPSILON);
            params.view_scale[3] = 1.0;
            if let Some(to_eye) = depth.orthographic_to_eye {
                params.ortho = to_eye.extend(1.0).to_array();
            }
        }
        Ok(GpuBrushStroke {
            input,
            pipeline,
            device: device.clone(),
            queue: queue.clone(),
            surface,
            visibility,
            alpha,
            view,
            tip,
            params,
            scratch: None,
            projection,
            written: Tiles::new(),
            spare_alpha: self.spare_alpha.clone(),
        })
    }
}
