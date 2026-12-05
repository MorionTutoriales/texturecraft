use super::smudge::{GpuSmudge, SmudgePipelines};
use super::{
    Arc, BTreeMap, BrushAlpha, BrushInput, Bvh, EyeDepth, GpuBrushStroke, GpuStencil, ImageRes, Mat4, Parameters, SpareAlpha, TILE, Tiles, UvGBuffer,
    Visibility, Weak, clear_tiles, extent, gpu_stencil, storage, texture,
};
use super::{IMAGE_ALPHA_KIND, LIBRARY_ALPHA_KIND};
use crate::gpu_alpha::AlphaGenerator;
use rayon::slice::ParallelSliceMut;
use texturecraft_paint::alphas::{LibraryAlpha, LibraryAlphaParams};

pub(crate) struct BrushPipeline {
    pub(super) shader: wgpu::ShaderModule,
    pub(super) layout: wgpu::PipelineLayout,
    /// The kernel's inputs (group 0), shared by the smudge's measure
    pub(super) inputs: wgpu::BindGroupLayout,
    /// The smudge passes by alpha kind and shared surfaces, as `pipelines`
    pub(super) smudge: BTreeMap<(u32, bool), SmudgePipelines>,
    /// By alpha kind and whether the kernel evaluates the other surfaces sharing a texel's UVs
    pub(super) pipelines: BTreeMap<(u32, bool), wgpu::ComputePipeline>,
    pub(super) rays: Option<(Weak<Bvh>, wgpu::Buffer, wgpu::Buffer)>,
    pub(super) depth: Option<(Weak<EyeDepth>, wgpu::TextureView)>,
    pub(super) stencil_image: Option<(Weak<ImageRes>, wgpu::TextureView)>,
    /// The library alpha generated on the GPU: its id, settings and side, and its texture
    pub(super) library_tip: Option<((String, LibraryAlphaParams, u32), wgpu::TextureView)>,
    pub(super) alpha_generator: Option<AlphaGenerator>,
    pub(super) image_tip: Option<(Weak<ImageRes>, wgpu::TextureView)>,
    pub(super) blank_tip: wgpu::TextureView,
    pub(super) projection_readback: Option<wgpu::ComputePipeline>,
    pub(super) spare_alpha: SpareAlpha,
    /// The surfaces sharing UVs with each texel's owner, for the last G-buffer that has them
    pub(super) covers: Option<(Weak<UvGBuffer>, SurfaceCovers)>,
    /// Bound when the set has no shared surfaces
    pub(super) no_covers: SurfaceCovers,
}

mod surface_covers;
pub(super) use surface_covers::SurfaceCovers;

/// Marks a texel's last covering triangle
const LAST_COVER: u32 = 1 << 31;

impl BrushPipeline {
    pub(crate) fn clear_visibility(&mut self) {
        self.rays = None;
        self.depth = None;
        self.stencil_image = None;
        self.covers = None;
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
                texture_entry(11, wgpu::TextureSampleType::Uint),
                storage(12, true),
            ],
        });
        let layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("tc_brush"), bind_group_layouts: &[Some(&inputs)], immediate_size: 0 });
        let source = concat!(
            include_str!("../shaders/rays.wgsl"),
            "\n",
            include_str!("../shaders/noise.wgsl"),
            "\n",
            include_str!("../shaders/brush.wgsl"),
            "\n",
            include_str!("../shaders/smudge.wgsl")
        );
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("tc_brush"), source: wgpu::ShaderSource::Wgsl(source.into()) });
        let blank_tip = texture(device, [1, 1], wgpu::TextureFormat::R32Float).create_view(&Default::default());
        let no_covers = SurfaceCovers {
            first: texture(device, [1, 1], wgpu::TextureFormat::R32Uint).create_view(&Default::default()),
            entries: super::storage(device, "tc_brush_no_covers", &[0_u32; 3]),
        };
        Self {
            shader,
            layout,
            inputs,
            smudge: BTreeMap::new(),
            pipelines: BTreeMap::new(),
            rays: None,
            depth: None,
            stencil_image: None,
            library_tip: None,
            alpha_generator: None,
            image_tip: None,
            blank_tip,
            projection_readback: None,
            spare_alpha: SpareAlpha::default(),
            covers: None,
            no_covers,
        }
    }

    pub(super) fn pipeline(&mut self, device: &wgpu::Device, alpha_kind: u32, shared_surfaces: bool) -> wgpu::ComputePipeline {
        // Specialize by shape and shared UVs so the simple brushes keep their smaller GPU kernels
        self.pipelines
            .entry((alpha_kind, shared_surfaces))
            .or_insert_with(|| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("tc_brush"),
                    layout: Some(&self.layout),
                    module: &self.shader,
                    entry_point: Some("brush"),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &[("alpha_kind", f64::from(alpha_kind)), ("shared_surfaces", f64::from(u8::from(shared_surfaces)))],
                        ..Default::default()
                    },
                    cache: None,
                })
            })
            .clone()
    }

    /// Drop the generated library tip and the surface covers (a failed brush start may have
    /// left them invalid, so the retry allocates them again)
    pub(crate) fn forget_failed_start(&mut self) {
        self.library_tip = None;
        self.covers = None;
    }

    /// Tests: whether surface covers are kept for a G-buffer
    #[cfg(test)]
    pub(crate) fn has_covers(&self) -> bool {
        self.covers.is_some()
    }

    /// Tests: the side of the library alpha the last brush generated
    #[cfg(test)]
    pub(crate) fn library_tip_side(&self) -> Option<u32> {
        self.library_tip.as_ref().map(|((_, _, side), _)| *side)
    }

    /// The library alpha `alpha` with `params`, generated on the GPU at `side` texels with its
    /// mip chain (kept until another alpha, setting or side is asked for). A GPU error is
    /// returned and nothing is kept, so the brush's memory retry generates it again.
    fn library_tip(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        alpha: &LibraryAlpha,
        params: &LibraryAlphaParams,
        side: u32,
    ) -> Result<wgpu::TextureView, String> {
        let key = (alpha.id.clone(), alpha.sanitized_parameters(params), side);
        if let Some((previous, view)) = &self.library_tip
            && *previous == key
        {
            return Ok(view.clone());
        }

        self.library_tip = None;
        let generator = self.alpha_generator.get_or_insert_with(|| AlphaGenerator::new(device));
        let texture = crate::gpu_trace::scoped(device, "library brush alpha", || generator.generate(device, queue, &alpha.gpu_spec(params), side))?;
        let view = texture.create_view(&Default::default());
        self.library_tip = Some((key, view.clone()));
        Ok(view)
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

        // Match full-size brush texel density within the device limit while preserving CPU tip detail
        if let Some(alpha) = input.settings.library_alpha() {
            let side = library_tip_side(input.settings.size, (input.uv.width, input.uv.height), device.limits().max_texture_dimension_2d);
            return Ok((self.library_tip(device, queue, alpha, &input.settings.alpha_library_params, side)?, LIBRARY_ALPHA_KIND));
        }

        self.library_tip = None;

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

    /// The surfaces sharing each texel's UVs with its owner (none when the set has no shared
    /// surfaces), kept for the G-buffer until another one asks
    fn surface_covers(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, input: &BrushInput) -> Result<SurfaceCovers, String> {
        if !input.uv.shared_surfaces {
            return Ok(self.no_covers.clone());
        }

        let key = Arc::downgrade(&input.uv);
        if let Some((previous, covers)) = &self.covers
            && previous.ptr_eq(&key)
        {
            return Ok(covers.clone());
        }

        self.covers = None;
        let limits = device.limits();
        let buffer_bytes = limits.max_storage_buffer_binding_size.min(limits.max_buffer_size);
        let entry_bytes = size_of::<[u32; 3]>() as u64;
        let storage_entries = buffer_bytes / entry_bytes;
        let refusal = || "The surfaces sharing UVs exceed this adapter's buffer limits.".to_owned();
        if storage_entries == 0 {
            return Err(refusal());
        }

        let max_entries = storage_entries.min(u64::from(LAST_COVER / 3 - 1)) as usize;
        let mut covers = texturecraft_paint::non_owner_covers(&input.mesh, input.material, &input.uv, max_entries).ok_or_else(refusal)?;
        covers.par_sort_unstable_by_key(|&(texel, triangle, _)| (texel, triangle));

        let (width, height) = (input.uv.width, input.uv.height);
        let mut first = vec![0_u32; width as usize * height as usize];
        let mut entries = Vec::with_capacity(covers.len().max(1) * 3);
        for (index, &(texel, triangle, [second, third])) in covers.iter().enumerate() {
            if first[texel] == 0 {
                first[texel] = index as u32 + 1;
            }

            let last = covers.get(index + 1).is_none_or(|next| next.0 != texel);
            entries.extend([triangle | if last { LAST_COVER } else { 0 }, second.to_bits(), third.to_bits()]);
        }
        if entries.is_empty() {
            entries.extend([0; 3]);
        }

        let first_texture = texture(device, [width, height], wgpu::TextureFormat::R32Uint);
        queue.write_texture(
            first_texture.as_image_copy(),
            bytemuck::cast_slice(&first),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 4), rows_per_image: None },
            extent(width, height),
        );
        let covers = SurfaceCovers { first: first_texture.create_view(&Default::default()), entries: storage(device, "tc_brush_covers", &entries) };
        self.covers = Some((key, covers.clone()));
        Ok(covers)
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

    /// `smudge_maps`: a smudge source the compositor already wrote (`smudge_source`)
    pub fn begin(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        input: BrushInput,
        surface: (wgpu::TextureView, wgpu::Buffer),
        mut source_maps: Option<super::smudge::SourceMaps>,
    ) -> Result<GpuBrushStroke, String> {
        let size = [input.uv.width, input.uv.height];
        if size.into_iter().any(|edge| !edge.is_multiple_of(TILE) || edge > device.limits().max_texture_dimension_2d) {
            return Err("unsupported GPU brush texture size".into());
        }

        if input.limit.as_ref().is_some_and(|(mask, _)| [mask.width(), mask.height()] != size || mask.comps() != 1) {
            return Err("The quick mask does not match the GPU brush texture size.".into());
        }

        let clone_coverage = input.clone.as_ref().and_then(|clone| clone.coverage.as_ref());
        if clone_coverage.is_some_and(|coverage| [coverage.width(), coverage.height()] != size || coverage.comps() != 1) {
            return Err("The clone source does not match the GPU brush texture size.".into());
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
        let covers = self.surface_covers(device, queue, &input)?;
        let pipeline = self.pipeline(device, kind, input.uv.shared_surfaces);
        let smudge = match &input.smudge {
            Some(source) => {
                let pipelines = self
                    .smudge
                    .entry((kind, input.uv.shared_surfaces))
                    .or_insert_with(|| SmudgePipelines::new(device, &self.shader, &self.inputs, kind, input.uv.shared_surfaces))
                    .clone();
                Some(GpuSmudge::new(device, queue, pipelines, size, source, source_maps.take())?)
            }
            None => None,
        };
        let clone_source = match &input.clone {
            Some(clone) => Some(super::clone_source::GpuClone::new(device, queue, size, clone, source_maps.take())?),
            None => None,
        };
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
            clone_offset: input.clone.as_ref().map_or([0; 2], |clone| clone_offset(clone.offset, size)),
            clone_mode: input.clone.as_ref().map_or(0, |clone| if clone.coverage.is_some() { 2 } else { 1 }),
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
            #[cfg(test)]
            failing_scratch_allocations: 0,
            projection,
            covers,
            written: Tiles::new(),
            spare_alpha: self.spare_alpha.clone(),
            smudge,
            clone_source,
            release_inputs: None,
        })
    }
}

/// A clone offset in texels as the shader adds it: one beyond the set reads nothing either way
pub(super) fn clone_offset(offset: [i64; 2], size: [u32; 2]) -> [i32; 2] {
    std::array::from_fn(|axis| {
        let side = i64::from(size[axis]);
        i32::try_from(offset[axis].clamp(-side, side)).unwrap_or(0)
    })
}

/// The side of a library tip for a brush of `size` (radius as a fraction of the mesh diagonal) on
/// a set of `set` texels: the stamp's diameter in set texels as a power of two, at least the CPU
/// image's side, at most `max_side`
pub(super) fn library_tip_side(size: f32, set: (u32, u32), max_side: u32) -> u32 {
    let diameter = (2.0 * size.max(0.0) * set.0.max(set.1) as f32).ceil().min(u32::MAX as f32) as u32;
    diameter.max(texturecraft_paint::alphas::BASE as u32).checked_next_power_of_two().unwrap_or(u32::MAX).min(max_side.max(1))
}
