#[cfg(all(test, not(target_arch = "wasm32")))]
use super::PRE_PASS_CHUNK_WINDOWS;
use super::{FIRST_GENERATOR, MaterialUnderlay, generator_p2, generator_p3a, p3b};

use super::{
    Arc, BTreeMap, BakeCache, BakedInputs, BandInputs, BandedInputs, COLOR_SELECTION_OPCODE, CompositePaintWindow, CompositePipelines, CompositeProgram,
    CompositeRegion, Cow, CurvatureCache, CurvatureGpu, CurvatureInput, CurvatureLevels, CurvatureResources, DECAL_PROJECTION, DeviceExt, DisplayKind,
    ENVIRONMENT_WORDS, FIELD_WORDS, GPU_PIPELINES_PENDING, GpuStencil, IMAGE_SOURCE_OPCODE, INPUT2, IdBake, IdBakeCache, IndexedParallelIterator,
    IntoParallelIterator, IntoParallelRefIterator, LOOKUP_WORDS, LateEnvironment, MAX_ID_UPLOAD_BYTES, MAX_TILE_WORK_PER_SUBMISSION, Mesh, NeighbourhoodFilter,
    NeighbourhoodGpu, NeighbourhoodRegion, Operation, ParallelIterator, ParallelSlice, ROWS, SEPARATE_MAPS, SurfaceCache, TILE_GENERATOR_OPCODE,
    TileImageAtlas, UvGBuffer, Vec3, WORKGROUP, Weak, WholeSetPass, Zeroable, channel_slot, check_texel_work, chunk_paint, composite_band_size, coverage_word,
    field_bounds, input_rows, input_texture, max_paint_words, packages, paint_windows, pipelines, pre_pass_budget, pre_pass_paint_words, scratch_limit, udim,
    validate_triangle_grid, write_input, write_separate_bakes,
};

/// Bytes per texel a flatten capture writes: four f32 ([`super::FlattenCapture`])
const CAPTURE_BYTES_PER_TEXEL: u32 = 16;

pub(crate) struct GpuCompositor {
    pub(super) pipelines: Arc<std::sync::Mutex<CompositePipelines>>,
    /// The renderer's compile progress and disk cache
    pub(super) compiles: Arc<crate::PipelineCompiles>,
    /// Compile new pipelines on worker threads (`set_asynchronous_compile`)
    pub(super) asynchronous: bool,
    pub(super) bindings: wgpu::BindGroupLayout,
    pub(super) pipeline_layout: wgpu::PipelineLayout,
    pub(super) filter_gpu: Option<NeighbourhoodGpu>,
    /// Take the neighbourhood kernels the tests on the shared device share
    pub(super) shared_test_kernels: bool,
    pub(super) lookup: wgpu::Buffer,
    pub(super) uniform_coverage: wgpu::Buffer,
    pub(super) coverage: Vec<(Weak<UvGBuffer>, wgpu::Buffer)>,
    pub(super) surfaces: Vec<SurfaceCache>,
    /// The UV grids (surface and coverage) each texture set's last composite read, so the memory
    /// budget counts and evicts them with the set's other inputs
    pub(super) grids: BTreeMap<usize, Vec<Weak<UvGBuffer>>>,
    /// UV grids still cached that no set's last composite reads: counted, and freed first when
    /// a chosen budget is exceeded
    pub(super) orphan_grids: Vec<Weak<UvGBuffer>>,
    pub(super) baked: BTreeMap<usize, BakeCache>,
    /// Bytes the texture sets' cached inputs may hold before the least recently used are evicted
    /// (`GpuMemoryBudget::bytes`)
    pub(crate) memory_budget: u64,
    /// When each texture set's inputs were last composited, for least-recently-used eviction
    pub(crate) last_use: BTreeMap<usize, u64>,
    pub(super) use_count: u64,
    pub(super) id_bakes: BTreeMap<usize, IdBakeCache>,
    pub(super) curvature: Option<CurvatureResources>,
    /// P3b: the whole-map generator fields at binding 17 (binding 16 is P2's micro maps), when the adapter has room for them
    pub(super) generator_fields: Option<p3b::GeneratorFieldsGpu>,
    /// P2: the micro detail passes and maps, and the empty maps of programs without them (bound
    /// with the curvature levels: None where the adapter has no room for them)
    pub(super) micro: Option<generator_p2::MicroGpu>,
    pub(super) default_micro_maps: Option<wgpu::TextureView>,
    pub(super) default_surface: wgpu::TextureView,
    pub(super) default_vertices: wgpu::Buffer,
    pub(super) default_baked: wgpu::TextureView,
    pub(super) default_id_bake: Option<wgpu::TextureView>,
    pub(super) default_brush_alpha: wgpu::TextureView,
    /// Bound in place of a live stroke's carried values
    pub(super) default_carried: wgpu::TextureView,
    pub(super) default_brush_stencil: GpuStencil,
    pub(super) default_tile_images: wgpu::TextureView,
    pub(super) tile_images: BTreeMap<usize, TileImageAtlas>,
    /// The projector depth raster's passes, compiled when a program first culls by depth
    pub(super) projector_depth: Option<crate::gpu_image_source::GpuProjectorDepth>,
    pub(super) paint_upload: Option<wgpu::Buffer>,
    /// The memory retry's paint window: half the largest window the failed attempt uploaded
    /// ([`Self::halve_paint_windows`]); None uses what the device binds
    pub(crate) paint_word_limit: Option<usize>,
    /// The largest paint window (words) the last update uploaded
    pub(crate) largest_paint_words: usize,
    pub(super) underlay_binding: bool,
    pub(super) underlays: BTreeMap<usize, (Weak<MaterialUnderlay>, wgpu::Buffer)>,
    /// The working buffer of the last update, reused while the next one fits it
    pub(super) scratch: Option<wgpu::Buffer>,
    /// Bytes of the last update's working space and paint upload (tests report them)
    pub(super) update_bytes: [u64; 2],
}

impl GpuCompositor {
    pub(crate) fn supports(device: &wgpu::Device) -> bool {
        let limits = device.limits();
        limits.max_storage_buffers_per_shader_stage >= 6
            && limits.max_sampled_textures_per_shader_stage >= 7
            && limits.max_uniform_buffers_per_shader_stage >= 2
            && limits.max_bindings_per_bind_group >= 22
            && limits.max_compute_invocations_per_workgroup >= WORKGROUP * WORKGROUP
            && limits.max_compute_workgroup_size_x >= WORKGROUP
            && limits.max_compute_workgroup_size_y >= WORKGROUP
    }

    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        Self::new_with(device, false, Arc::default())
    }

    /// `GpuCompositor::new`, taking the pipelines and kernels the tests on the shared device
    /// share when `shared` ([`crate::headless::Headless::for_tests`])
    pub(crate) fn new_with(device: &wgpu::Device, shared: bool, compiles: Arc<crate::PipelineCompiles>) -> Self {
        let binding = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty, count: None };
        let buffer = |ty| wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None };
        let uniform = buffer(wgpu::BufferBindingType::Uniform);
        let read = buffer(wgpu::BufferBindingType::Storage { read_only: true });
        let write = buffer(wgpu::BufferBindingType::Storage { read_only: false });
        let texture = |sample_type, view_dimension| wgpu::BindingType::Texture { sample_type, view_dimension, multisampled: false };
        let uint = texture(wgpu::TextureSampleType::Uint, wgpu::TextureViewDimension::D2);
        let array = texture(wgpu::TextureSampleType::Uint, wgpu::TextureViewDimension::D2Array);
        let float = texture(wgpu::TextureSampleType::Float { filterable: false }, wgpu::TextureViewDimension::D2);
        let limits = device.limits();

        // Micro maps and detail sizes share the curvature pipeline
        let supports_curvature = limits.max_sampled_textures_per_shader_stage >= 10
            && limits.max_uniform_buffers_per_shader_stage >= 3
            && limits.max_bindings_per_bind_group >= 19
            && limits.max_storage_textures_per_shader_stage >= 1
            && limits.max_compute_workgroup_size_x >= 64;
        let supports_id = limits.max_sampled_textures_per_shader_stage >= 8 + 3 * u32::from(supports_curvature) && limits.max_bindings_per_bind_group >= 16;
        let mut entries = vec![
            binding(0, uniform),
            binding(1, read),
            binding(2, read),
            binding(3, write),
            binding(4, read),
            binding(5, read),
            binding(6, uint),
            binding(7, read),
            binding(8, uint),
            binding(9, uint),
            binding(10, array),
            binding(11, float),
            binding(12, uniform),
            // A live clone's or smudge's carried values (scalar and color layers)
            binding(20, array),
            binding(21, array),
        ];
        if supports_curvature {
            entries.extend([binding(13, uint), binding(14, uniform)]);

            // P2: the micro detail maps and the micro curvature detail sizes
            entries.push(binding(16, texture(wgpu::TextureSampleType::Float { filterable: false }, wgpu::TextureViewDimension::D2Array)));
            entries.push(binding(18, uint));
        }
        if supports_id {
            entries.push(binding(15, uint));
        }

        // Whole-map fields require another sampled texture alongside the curvature and ID inputs
        let supports_fields = supports_curvature
            && supports_id
            && limits.max_sampled_textures_per_shader_stage >= 12
            && limits.max_bindings_per_bind_group >= 19
            && limits.max_storage_buffers_per_shader_stage >= 2;
        if supports_fields {
            entries.push(binding(17, texture(wgpu::TextureSampleType::Float { filterable: false }, wgpu::TextureViewDimension::D2Array)));
        }
        let underlay_binding = CompositeProgram::material_underlay_limit(&limits) > 0;
        if underlay_binding {
            entries.push(binding(19, read));
        }
        let bindings = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("tc_gpu_composite_bindings"), entries: &entries });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tc_gpu_composite_layout"),
            bind_group_layouts: &[Some(&bindings)],
            immediate_size: 0,
        });
        let values = texturecraft_texel::srgb_lut().map(u32::from);
        let lookup = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("tc_composite_srgb"),
            contents: bytemuck::cast_slice(&values),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let uniform_coverage = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("tc_composite_uniform_coverage"),
            contents: &[0; 4],
            usage: wgpu::BufferUsages::STORAGE,
        });
        let default_surface = input_texture(device, "tc_composite_empty_surface", (1, 1), 1, wgpu::TextureFormat::Rg32Uint).create_view(&Default::default());
        let default_vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("tc_composite_empty_vertices"),
            contents: &[0; 32],
            usage: wgpu::BufferUsages::STORAGE,
        });
        let default_baked = input_texture(device, "tc_composite_empty_bakes", (1, 1), 1, wgpu::TextureFormat::Rgba32Uint).create_view(&Default::default());
        let default_brush_alpha =
            input_texture(device, "tc_composite_empty_brush_alpha", (1, 1), 1, wgpu::TextureFormat::R16Uint).create_view(&Default::default());
        Self {
            pipelines: pipelines::shared(shared, supports_curvature, supports_id, supports_fields),
            compiles,
            shared_test_kernels: shared,
            asynchronous: false,
            bindings,
            pipeline_layout,
            filter_gpu: None,
            lookup,
            uniform_coverage,
            coverage: Vec::new(),
            surfaces: Vec::new(),
            grids: BTreeMap::new(),
            orphan_grids: Vec::new(),
            baked: BTreeMap::new(),
            memory_budget: crate::gpu_memory::GpuMemoryBudget::default().bytes(),
            last_use: BTreeMap::new(),
            use_count: 0,
            id_bakes: BTreeMap::new(),
            curvature: supports_curvature.then(|| CurvatureResources { gpu: None, empty: CurvatureLevels::empty(device), cache: BTreeMap::new() }),
            generator_fields: supports_fields.then(|| p3b::GeneratorFieldsGpu::new(device)),
            micro: None,
            default_micro_maps: supports_curvature.then(|| generator_p2::empty_maps(device)),
            default_surface,
            default_vertices,
            default_baked,
            default_id_bake: supports_id
                .then(|| input_texture(device, "tc_composite_empty_id_bake", (1, 1), 1, wgpu::TextureFormat::Rgba32Uint).create_view(&Default::default())),
            default_brush_alpha,
            default_carried: TileImageAtlas::empty_view(device),
            default_brush_stencil: GpuStencil::empty(device),
            default_tile_images: TileImageAtlas::empty_view(device),
            tile_images: BTreeMap::new(),
            projector_depth: None,
            paint_upload: None,
            paint_word_limit: None,
            largest_paint_words: 0,
            underlay_binding,
            underlays: BTreeMap::new(),
            scratch: None,
            update_bytes: [0; 2],
        }
    }

    pub(super) fn surface_inputs(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        program: &CompositeProgram,
    ) -> Result<(wgpu::TextureView, wgpu::Buffer), String> {
        let Some((mesh, gbuf)) = &program.surface else {
            if program.needs_surface || !program.geometry.parts.is_empty() {
                return Err("Missing UV surface inputs for GPU layer composition".into());
            }

            return Ok((self.default_surface.clone(), self.default_vertices.clone()));
        };

        if program.needs_surface {
            return self.uv_surface(device, queue, mesh, gbuf);
        }

        validate_triangle_grid(gbuf)?;

        // A geometry-only mask needs triangle IDs but no barycentrics or surface vertices
        self.release_unused_surfaces();
        let key = Arc::downgrade(gbuf);
        if let Some(cache) = self.surfaces.iter().find(|cache| cache.gbuf.ptr_eq(&key)) {
            return Ok((cache.view.clone(), self.default_vertices.clone()));
        }

        let size = (gbuf.width, gbuf.height);
        if size.0.max(size.1) > device.limits().max_texture_dimension_2d {
            return Err("UV triangle data exceeds the GPU limits".into());
        }

        let texture = input_texture(device, "tc_composite_uv_triangles", size, 1, wgpu::TextureFormat::R32Uint);
        for (band, triangles) in gbuf.tri.chunks((size.0 * ROWS) as usize).enumerate() {
            write_input(queue, &texture, (size.0, triangles.len() as u32 / size.0), (band as u32 * ROWS, 0), triangles);
        }
        let view = texture.create_view(&Default::default());
        self.surfaces.push(SurfaceCache { gbuf: key, view: view.clone(), vertices: None });
        Ok((view, self.default_vertices.clone()))
    }

    pub(crate) fn uv_surface(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &Arc<Mesh>,
        gbuf: &Arc<UvGBuffer>,
    ) -> Result<(wgpu::TextureView, wgpu::Buffer), String> {
        validate_triangle_grid(gbuf)?;
        if gbuf.bary.len() != gbuf.tri.len() {
            return Err("The UV surface is missing barycentric data.".into());
        }

        self.release_unused_surfaces();
        let key = Arc::downgrade(gbuf);
        if let Some((view, vertices)) =
            self.surfaces.iter().find(|cache| cache.gbuf.ptr_eq(&key)).and_then(|cache| cache.vertices.as_ref().map(|vertices| (&cache.view, vertices)))
        {
            return Ok((view.clone(), vertices.clone()));
        }

        if gbuf.width.max(gbuf.height) > device.limits().max_texture_dimension_2d {
            return Err("UV surface data exceeds the GPU limits".into());
        }

        self.surfaces.retain(|cache| !cache.gbuf.ptr_eq(&key));
        let vertices = Self::surface_vertices(device, mesh)?;
        let texture = input_texture(device, "tc_composite_uv_surface", (gbuf.width, gbuf.height), 1, wgpu::TextureFormat::Rg32Uint);
        let stride = (gbuf.width * ROWS) as usize;
        let mut pixels = Vec::new();
        for (band, (tri, bary)) in gbuf.tri.chunks(stride).zip(gbuf.bary.chunks(stride)).enumerate() {
            tri.par_iter()
                .zip(bary)
                .map(|(&tri, &[u, v])| {
                    let pack = |x: f32| u32::from(texturecraft_texel::to_u16(x));
                    [tri, pack(u) | (pack(v) << 16)]
                })
                .collect_into_vec(&mut pixels);
            write_input(queue, &texture, (gbuf.width, tri.len() as u32 / gbuf.width), (band as u32 * ROWS, 0), &pixels);
        }
        let view = texture.create_view(&Default::default());
        self.surfaces.push(SurfaceCache { gbuf: key, view: view.clone(), vertices: Some(vertices.clone()) });
        Ok((view, vertices))
    }

    /// The surface vertices of `mesh` the UV surface's triangles index
    pub(super) fn surface_vertices(device: &wgpu::Device, mesh: &Mesh) -> Result<wgpu::Buffer, String> {
        // Two vec4 per vertex, then the tangents two per 32-byte element (`surface_tangent` in WGSL)
        let limits = device.limits();
        let vertex_bytes = (mesh.indices.len() as u64 + (mesh.indices.len() as u64).div_ceil(2)) * 32;
        if vertex_bytes > limits.max_storage_buffer_binding_size.min(limits.max_buffer_size) {
            return Err("UV surface data exceeds the GPU limits".into());
        }

        let (lo, hi) = mesh.bounds();
        let center = (lo + hi) * 0.5;
        let radius = ((hi - lo).length() * 0.5).max(1e-4);
        let mut vertex_data = Vec::with_capacity(mesh.indices.len() + mesh.indices.len().div_ceil(2));
        vertex_data.extend(mesh.indices.iter().map(|&index| {
            let index = index as usize;
            let pos = (mesh.positions.get(index).copied().unwrap_or_default() - center) / radius;
            let normal = mesh.normals.get(index).copied().unwrap_or(Vec3::Y);
            let uv = mesh.uvs.get(index).copied().unwrap_or_default();
            [pos.extend(uv.x).to_array(), normal.extend(uv.y).to_array()]
        }));

        // Pack two tangents per element to preserve the shared brush and stencil vertex stride
        let tangent = |index: Option<&u32>| index.and_then(|&index| mesh.tangents.get(index as usize)).copied().unwrap_or_default().to_array();
        vertex_data.extend(mesh.indices.chunks(2).map(|pair| [tangent(pair.first()), tangent(pair.get(1))]));
        let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("tc_composite_surface_vertices"),
            contents: bytemuck::cast_slice(&vertex_data),
            usage: wgpu::BufferUsages::STORAGE,
        });
        Ok(vertices)
    }

    /// Tests: whether the baked inputs cached under `ts` include `map`
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn caches_baked_map(&self, ts: usize, map: &Arc<Vec<f32>>) -> bool {
        self.baked.get(&ts).is_some_and(|cache| cache.maps.iter().flatten().any(|cached| cached.upgrade().is_some_and(|cached| Arc::ptr_eq(&cached, map))))
    }

    /// Bytes texture set `ts`'s cached inputs hold, its CPU material underlay and its micro height
    /// captures' (`usize::MAX - ts`) included; the UV grids count once for all sets ([`Self::grid_bytes`])
    fn cached_bytes(&self, ts: usize) -> u64 {
        let key_bytes = |key: usize| {
            let baked = self.baked.get(&key).map_or(0, |cache| cache.bytes);
            let id_bake = self.id_bakes.get(&key).map_or(0, |cache| cache.bytes);
            let atlas = self.tile_images.get(&key).map_or(0, |atlas| atlas.bytes);
            let micro = self.micro.as_ref().map_or(0, |micro| micro.cached_bytes(key));
            let underlay = self.underlays.get(&key).map_or(0, |(_, buffer)| buffer.size());
            baked + id_bake + atlas + micro + underlay
        };
        key_bytes(ts) + key_bytes(usize::MAX - ts)
    }

    /// Bytes the UV surfaces (their vertices included) and coverage buffers of the tracked grids
    /// (read by a set's last composite, or orphaned) hold on the device, each grid once however
    /// many sets read it
    fn grid_bytes(&self) -> u64 {
        let tracked = |grid: &Weak<UvGBuffer>| self.grids.values().flatten().chain(&self.orphan_grids).any(|known| known.ptr_eq(grid));
        let surfaces: u64 = self
            .surfaces
            .iter()
            .filter(|cache| tracked(&cache.gbuf))
            .map(|cache| {
                let texture = cache.view.texture();
                let texel = texture.format().block_copy_size(None).map_or(0, u64::from);
                u64::from(texture.width()) * u64::from(texture.height()) * texel + cache.vertices.as_ref().map_or(0, wgpu::Buffer::size)
            })
            .sum();
        let coverage: u64 = self.coverage.iter().filter(|(grid, _)| tracked(grid)).map(|(_, buffer)| buffer.size()).sum();
        surfaces + coverage
    }

    /// Bytes all texture sets' cached inputs hold
    fn held_bytes(&self) -> u64 {
        self.last_use.keys().map(|&set| self.cached_bytes(set)).sum::<u64>() + self.grid_bytes()
    }

    /// Free the UV surfaces and coverage buffers of `grids` that no texture set's last composite
    /// reads
    fn release_unread_grids(&mut self, grids: &[Weak<UvGBuffer>]) {
        let read = |grid: &Weak<UvGBuffer>| self.grids.values().flatten().any(|other| other.ptr_eq(grid));
        let unused: Vec<Weak<UvGBuffer>> = grids.iter().filter(|grid| !read(grid)).cloned().collect();
        let unused = |grid: &Weak<UvGBuffer>| unused.iter().any(|old| old.ptr_eq(grid));
        self.surfaces.retain(|cache| !unused(&cache.gbuf));
        self.coverage.retain(|(grid, _)| !unused(grid));
    }

    /// Track grids no set reads any more as orphans, so they stay counted and evictable
    fn orphan(&mut self, grids: Vec<Weak<UvGBuffer>>) {
        for grid in grids {
            let read = self.grids.values().flatten().chain(&self.orphan_grids).any(|known| known.ptr_eq(&grid));
            if !read && grid.strong_count() != 0 {
                self.orphan_grids.push(grid);
            }
        }
    }

    /// Record the UV grids texture set `ts`'s composite reads, each once; a grid it read before
    /// that no set reads now stays counted as an orphan until a chosen budget frees it
    pub(super) fn set_grids(&mut self, ts: usize, grids: impl IntoIterator<Item = Weak<UvGBuffer>>) {
        let mut read: Vec<Weak<UvGBuffer>> = Vec::new();
        for grid in grids {
            if !read.iter().any(|known| known.ptr_eq(&grid)) {
                read.push(grid);
            }
        }
        self.orphan_grids.retain(|orphan| !read.iter().any(|grid| grid.ptr_eq(orphan)));
        let previous = self.grids.insert(ts, read).unwrap_or_default();
        self.orphan(previous);
    }

    /// Free every texture set's cached inputs and working buffers after the GPU ran out of memory,
    /// keeping the compiled pipelines
    pub(crate) fn release_all_inputs(&mut self) {
        self.clear_baked_inputs();
        self.tile_images.clear();
        self.underlays.clear();
        if let Some(fields) = &mut self.generator_fields {
            fields.retain_texture_sets(0);
        }

        self.surfaces.clear();
        self.coverage.clear();
        self.grids.clear();
        self.orphan_grids.clear();
        self.scratch = None;
        self.paint_upload = None;
        self.last_use.clear();
    }

    /// After running out of GPU memory: the next update uploads paint in windows of half the
    /// largest one this update used, instead of asking for the same size again
    pub(crate) fn halve_paint_windows(&mut self) {
        self.paint_word_limit = (self.largest_paint_words > 1).then_some(self.largest_paint_words / 2);
    }

    /// Mark texture set `ts` as just composited, then evict the inputs of the least recently
    /// composited other sets while all cached inputs exceed the memory budget
    pub(crate) fn make_room(&mut self, ts: usize) {
        self.use_count += 1;
        self.last_use.insert(ts, self.use_count);
        let budget = self.memory_budget;

        // Auto tracks recency for a later budget change but evicts only on allocation failure
        if budget == u64::MAX {
            return;
        }

        while self.held_bytes() > budget {
            // Grids no set reads go first
            if !self.orphan_grids.is_empty() {
                let orphans = std::mem::take(&mut self.orphan_grids);
                self.release_unread_grids(&orphans);
                continue;
            }

            let oldest = self.last_use.iter().filter(|&(&set, _)| set != ts).min_by_key(|&(_, &used)| used).map(|(&set, _)| set);
            let Some(oldest) = oldest else { break };

            self.release_inputs(oldest);
            self.release_inputs(usize::MAX - oldest);
            let grids = self.grids.remove(&oldest).unwrap_or_default();
            self.release_unread_grids(&grids);
            self.last_use.remove(&oldest);
        }
    }

    pub(crate) fn retain_texture_sets(&mut self, count: usize) {
        self.last_use.retain(|&ts, _| ts < count);
        let removed: Vec<Weak<UvGBuffer>> = self.grids.range(count..).flat_map(|(_, grids)| grids.iter().cloned()).collect();
        self.grids.retain(|&ts, _| ts < count);
        self.orphan(removed);
        self.release_unused_surfaces();
        self.baked.retain(|&ts, _| ts < count);
        self.id_bakes.retain(|&ts, _| ts < count);
        if let Some(curvature) = &mut self.curvature {
            curvature.cache.retain(|&ts, _| ts < count);
        }
        if let Some(fields) = &mut self.generator_fields {
            fields.retain_texture_sets(count);
        }
        if let Some(micro) = &mut self.micro {
            micro.retain_texture_sets(count);
        }

        self.tile_images.retain(|&ts, _| ts < count);
        self.underlays.retain(|&ts, _| ts < count);
    }

    pub(crate) fn release_unused_surfaces(&mut self) {
        if let Some(micro) = &mut self.micro {
            micro.release_unused();
        }

        self.tile_images.retain(|_, atlas| atlas.is_live());
        self.underlays.retain(|_, (material, _)| material.strong_count() != 0);
        self.surfaces.retain(|cache| cache.gbuf.strong_count() != 0);
        self.coverage.retain(|(grid, _)| grid.strong_count() != 0);
        self.orphan_grids.retain(|grid| grid.strong_count() != 0);
        self.id_bakes.retain(|_, cache| cache.data.strong_count() != 0);
        if let Some(curvature) = &mut self.curvature {
            curvature.cache.retain(|_, cache| cache.map.strong_count() != 0 && cache.gbuf.strong_count() != 0);
        }
        if let Some(fields) = &mut self.generator_fields {
            fields.release_unused();
        }
    }

    pub(crate) fn clear_baked_inputs(&mut self) {
        if let Some(micro) = &mut self.micro {
            micro.retain_texture_sets(0);
        }

        self.baked.clear();
        self.id_bakes.clear();
        if let Some(curvature) = &mut self.curvature {
            curvature.cache.clear();
        }
    }

    pub(crate) fn release_inputs(&mut self, ts: usize) {
        self.baked.remove(&ts);
        self.id_bakes.remove(&ts);
        if let Some(curvature) = &mut self.curvature {
            curvature.cache.remove(&ts);
        }
        if let Some(fields) = &mut self.generator_fields {
            fields.release(ts);
        }
        if let Some(micro) = &mut self.micro {
            micro.release(ts);
            micro.release(usize::MAX - ts);
        }

        self.tile_images.remove(&ts);
        self.underlays.remove(&ts);
    }

    pub(super) fn id_bake_input(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ts: usize,
        id_bake: Option<&IdBake>,
    ) -> Result<Option<wgpu::TextureView>, String> {
        let Some(id_bake) = id_bake else {
            self.id_bakes.remove(&ts);
            return Ok(self.default_id_bake.clone());
        };

        if self.default_id_bake.is_none() {
            return Err("Color selection exceeds the adapter's sampled-texture limit.".into());
        }

        let data = Arc::downgrade(&id_bake.data);
        if let Some(cache) = self.id_bakes.get(&ts).filter(|cache| cache.size == id_bake.size && cache.data.ptr_eq(&data)) {
            return Ok(Some(cache.view.clone()));
        }

        let [width, height] = id_bake.size;

        // Pack four RGB words per texel so complete bake rows can upload directly
        let packed_height = (u64::from(height) * 3).div_ceil(4) as u32;
        let dimensions = device.limits().max_texture_dimension_2d;
        if width.max(packed_height) > dimensions {
            return Err("The ID map exceeds the adapter's GPU texture dimensions.".into());
        }

        self.id_bakes.remove(&ts);
        let texture = input_texture(device, "tc_composite_id_bake", (width, packed_height), 1, wgpu::TextureFormat::Rgba32Uint);
        let row_words = width as usize * 4;
        let word_count = width as usize * height as usize * 3;
        let mut tail_row = Vec::new();
        let mut pending = 0;
        for (band, source) in id_bake.data[..word_count].chunks(row_words * ROWS as usize).enumerate() {
            let rows = source.len() / row_words;
            let top = band as u32 * ROWS;
            let (full, tail) = source.split_at(rows * row_words);
            if rows > 0 {
                let full: &[[f32; 4]] = bytemuck::cast_slice(full);
                write_input(queue, &texture, (width, rows as u32), (top, 0), full);
            }
            if !tail.is_empty() {
                tail_row.extend_from_slice(tail);
                tail_row.resize(row_words, 0.0);
                let padded: &[[f32; 4]] = bytemuck::cast_slice(&tail_row);
                write_input(queue, &texture, (width, 1), (top + rows as u32, 0), padded);
            }
            pending += std::mem::size_of_val(source);
            if pending >= MAX_ID_UPLOAD_BYTES {
                let submission = queue.submit([]);
                #[cfg(not(target_arch = "wasm32"))]
                device.poll(wgpu::PollType::Wait { submission_index: Some(submission), timeout: None }).map_err(|error| error.to_string())?;
                #[cfg(target_arch = "wasm32")]
                let _ = submission;
                pending = 0;
            }
        }
        let view = texture.create_view(&Default::default());
        let bytes = u64::from(width) * u64::from(packed_height) * size_of::<[u32; 4]>() as u64;
        self.id_bakes.insert(ts, IdBakeCache { size: id_bake.size, data, view: view.clone(), bytes });
        Ok(Some(view))
    }

    pub(super) fn baked_input(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ts: usize,
        baked: Option<&BakedInputs>,
    ) -> Result<wgpu::TextureView, String> {
        let Some(baked) = baked else {
            self.baked.remove(&ts);
            return Ok(self.default_baked.clone());
        };

        let size = (baked.width, baked.height);
        let refs: Vec<_> = baked.maps.iter().chain(&baked.rows).map(|map| map.as_ref().map(Arc::downgrade)).collect();
        if let Some(cache) = self.baked.get(&ts).filter(|cache| {
            size == cache.size
                && refs.len() == cache.maps.len()
                && refs.iter().zip(&cache.maps).all(|(a, b)| match (a, b) {
                    (Some(a), Some(b)) => a.ptr_eq(b),
                    (None, None) => true,
                    _ => false,
                })
        }) {
            return Ok(cache.view.clone());
        }

        // Reserve separate rows for each map height before the header
        let separate = baked.separate().then(|| baked.separate_layout());
        let rows = match separate {
            Some((_, header)) => header.checked_add(SEPARATE_MAPS.div_ceil(size.0.max(1) as usize) as u32),
            None => size.1.checked_mul(baked.blocks()),
        }
        .ok_or("Baked maps exceed the GPU texture dimensions")?;
        if size.0.max(rows) > device.limits().max_texture_dimension_2d {
            return Err("Baked maps exceed the GPU texture dimensions".into());
        }

        self.baked.remove(&ts);
        let bytes = u64::from(size.0) * u64::from(rows) * size_of::<[u32; 4]>() as u64;

        // Three full-precision scalars and one packed normal fit in one atlas texel
        let texture = input_texture(device, "tc_composite_bakes", (size.0, rows), 1, wgpu::TextureFormat::Rgba32Uint);
        if let Some(layout) = separate {
            write_separate_bakes(queue, &texture, baked, layout);
            let view = texture.create_view(&Default::default());
            self.baked.insert(ts, BakeCache { size, maps: refs, view: view.clone(), bytes });
            return Ok(view);
        }

        let mut texels = Vec::new();
        for block in 0..baked.blocks() {
            for top in (0..size.1).step_by(ROWS as usize) {
                let end = (top + ROWS).min(size.1);
                super::banded_inputs::pack_bake_rows(baked, block, [top, end], &mut texels);
                write_input(queue, &texture, (size.0, end - top), (block * size.1 + top, 0), &texels);
            }
        }
        let view = texture.create_view(&Default::default());
        self.baked.insert(ts, BakeCache { size, maps: refs, view: view.clone(), bytes });
        Ok(view)
    }

    pub(super) fn coverage_buffer(&mut self, device: &wgpu::Device, map: Option<&Arc<UvGBuffer>>) -> Result<wgpu::Buffer, String> {
        let Some(map) = map else { return Ok(self.uniform_coverage.clone()) };
        validate_triangle_grid(map)?;
        let key = Arc::downgrade(map);
        self.coverage.retain(|(cached, _)| cached.strong_count() != 0);
        if let Some((_, buffer)) = self.coverage.iter().find(|(cached, _)| key.ptr_eq(cached)) {
            return Ok(buffer.clone());
        }

        let width = map.width as usize;
        let words_per_row = width.div_ceil(32);
        let count = words_per_row * map.height as usize;
        let limits = device.limits();
        if (count * 4) as u64 > limits.max_storage_buffer_binding_size.min(limits.max_buffer_size) {
            return Err("UV padding data exceeds the adapter's storage-buffer limit".into());
        }

        // Each word packs 32 coverage samples. The same buffer serves every display resolution
        let words: Vec<u32> = if width.is_multiple_of(32) {
            map.tri.par_chunks(32).map(coverage_word).collect()
        } else {
            (0..count)
                .into_par_iter()
                .map(|i| {
                    let row = i / words_per_row * width;
                    let start = row + i % words_per_row * 32;
                    coverage_word(&map.tri[start..(start + 32).min(row + width)])
                })
                .collect()
        };
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("tc_composite_coverage"),
            contents: bytemuck::cast_slice(&words),
            usage: wgpu::BufferUsages::STORAGE,
        });
        self.coverage.push((key, buffer.clone()));
        Ok(buffer)
    }

    pub(super) fn curvature_inputs(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ts: usize,
        program: &CompositeProgram,
        baked_view: &wgpu::TextureView,
    ) -> Result<Option<CurvatureLevels>, String> {
        let needed = program.curvature_sizes;
        let source = program.baked.as_ref().and_then(|baked| baked.maps[2].as_ref().map(|map| (baked, map))).filter(|_| needed.contains(&true));
        let Some((baked, map)) = source else {
            return Ok(self.curvature.as_mut().map(|curvature| {
                curvature.cache.remove(&ts);
                curvature.empty.clone()
            }));
        };

        let Some(curvature) = &self.curvature else {
            return Err("Curvature detail sizes exceed the GPU adapter's binding or dispatch limits.".into());
        };

        let (_, gbuf) = program.surface.as_ref().ok_or("Curvature detail is missing its UV coverage.")?;
        let key = Arc::downgrade(gbuf);
        let map = Arc::downgrade(map);
        let size = [baked.width, baked.height];
        if let Some(cache) = curvature.cache.get(&ts).filter(|cache| cache.gbuf.ptr_eq(&key) && cache.map.ptr_eq(&map) && cache.size == size)
            && needed.iter().zip(cache.needed).all(|(&required, present)| !required || present)
        {
            return Ok(Some(cache.levels.clone()));
        }

        if let Some(curvature) = self.curvature.as_mut() {
            curvature.cache.remove(&ts);
        }
        let levels = self.curvature_levels(device, queue, program, baked_view)?;
        let curvature = self.curvature.as_mut().ok_or("The GPU curvature adapter is unavailable.")?;
        curvature.cache.insert(ts, CurvatureCache { gbuf: key, map, size, needed, levels: levels.clone() });
        Ok(Some(levels))
    }

    /// The curvature detail sizes `program` reads, blurred from the curvature in `baked_view`'s
    /// texels (the bake's, or P2's bake with a micro curvature added); no cache
    pub(super) fn curvature_levels(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        program: &CompositeProgram,
        baked_view: &wgpu::TextureView,
    ) -> Result<CurvatureLevels, String> {
        let baked = program.baked.as_ref().ok_or("Curvature detail is missing its bake.")?;
        let (_, gbuf) = program.surface.as_ref().ok_or("Curvature detail is missing its UV coverage.")?;
        let size = [baked.width, baked.height];
        let needed = program.curvature_sizes;

        // Pad and coarsen each UV block independently, including partially covered blocks
        let layout = program.udim_layout.as_ref();
        let block = layout.map_or(size, |layout| [size[0] / layout.grid.cols.max(1), size[1] / layout.grid.rows.max(1)]);
        let scales = layout.filter(|layout| layout.scaled).map_or((0, &[][..]), |layout| (layout.block, layout.scales.as_slice()));
        let partly_covered = gbuf.covered_count() != gbuf.tri.len() || !scales.1.is_empty();
        let coverage = partly_covered.then(|| self.coverage_buffer(device, Some(gbuf))).transpose()?;
        let curvature = self.curvature.as_mut().ok_or("The GPU curvature adapter is unavailable.")?;
        let gpu = curvature.gpu.get_or_insert_with(|| CurvatureGpu::new(device));
        let working_size = [gbuf.width, gbuf.height];
        gpu.build(device, queue, CurvatureInput { baked: baked_view, bake_size: size, coverage: coverage.as_ref(), working_size, needed, block, scales })
    }

    pub(super) fn tile_atlas(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ts: usize,
        program: &CompositeProgram,
    ) -> Result<Option<&TileImageAtlas>, String> {
        let gray: Vec<_> = program.tile_patterns.image_sources().collect();
        let color: Vec<_> = program.material_images.atlas_images().collect();
        let raw = program.material_images.raw_planes();
        if gray.is_empty() && color.is_empty() && raw.is_empty() {
            self.tile_images.remove(&ts);
            return Ok(None);
        }

        if self.tile_images.get(&ts).is_none_or(|atlas| !atlas.matches(&gray, &color, raw)) {
            self.tile_images.remove(&ts);
            if self.projector_depth.is_none() && raw.iter().any(|plane| plane.raster.is_some()) {
                self.projector_depth = Some(crate::gpu_image_source::GpuProjectorDepth::new(device)?);
            }
            let atlas = TileImageAtlas::new(device, queue, &gray, &color, raw, self.projector_depth.as_ref())?;
            self.tile_images.insert(ts, atlas);
        }
        Ok(self.tile_images.get(&ts))
    }

    /// Compose bands into reusable GPU scratch space, then copy them into display textures.
    /// Indexed/SRGB and floating-point maps use the same formats as the CPU uploader.
    pub(crate) fn compose(
        &mut self,
        gpu: (&wgpu::Device, &wgpu::Queue),
        program: &CompositeProgram,
        target: (usize, (u32, u32), u32, Option<CompositeRegion>),
        textures: &[&wgpu::Texture],
        submitted: &mut Option<CompositeRegion>,
    ) -> Result<(), String> {
        let (device, queue) = gpu;
        let (ts, source_size, shift, region) = target;
        self.largest_paint_words = 0;

        // P2: the anchor heights micro details read, composited by their capture programs first
        let captures = if program.micro.captures_anchors() { generator_p2::compose_captures(self, gpu, (ts, source_size), program)? } else { Vec::new() };

        let base = textures.first().ok_or("The GPU output textures are missing.")?;
        let extent = if program.is_capture() { source_size } else { (base.width(), base.height()) };
        let region = region.map(|r| r.viewport(shift, extent)).unwrap_or(CompositeRegion { min: [0; 2], max: [extent.0, extent.1] });

        // Capture output starts at row zero even when its source band starts later
        let output_top = if program.is_capture() { region.min[1] } else { 0 };
        let width = region.max[0].saturating_sub(region.min[0]);
        let height = region.max[1].saturating_sub(region.min[1]);
        if width == 0 || height == 0 {
            return Ok(());
        }

        let selection_work = if program.id_bake.is_some() {
            program.operations.iter().filter(|op| op.ids[1] == COLOR_SELECTION_OPCODE).map(|op| u64::from(op.procedural[2])).sum()
        } else {
            0
        };
        let pattern_work = program.tile_work_per_pixel()?;
        check_texel_work(pattern_work)?;
        let tile_work = pattern_work.saturating_add(program.groups.work_per_pixel()).saturating_add(selection_work);
        let grouped = program.groups.depth != 0;
        let radius = program.coverage.as_ref().map_or(0, |(_, radius)| *radius);

        // A band's halo leaves out the stages the whole-set pre-pass evaluates
        let whole = program.filters.whole_set();
        let halo = radius.saturating_add(program.filters.band_reach(whole.as_ref()));
        let limits = device.limits();

        // Tiling: row-addressed inputs the device cannot hold whole upload per chunk of rows
        let banded = BandedInputs::plan(&limits, program, whole.is_some())?;
        let underlay = match &program.underlay {
            Some(material) => {
                let bytes = (material.words.len() * size_of::<u32>()) as u64;
                if !self.underlay_binding || material.size != source_size || bytes > limits.max_buffer_size.min(limits.max_storage_buffer_binding_size) {
                    return Err("The CPU material underlay exceeds the GPU compositor limits.".into());
                }

                let key = Arc::downgrade(material);
                if self.underlays.get(&ts).is_none_or(|(old, _)| !old.ptr_eq(&key)) {
                    let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("tc_cpu_material_underlay"),
                        contents: bytemuck::cast_slice(&material.words),
                        usage: wgpu::BufferUsages::STORAGE,
                    });
                    self.underlays.insert(ts, (key, buffer));
                }
                self.underlays.get(&ts).map(|(_, buffer)| buffer.clone())
            }
            None => None,
        };
        let scratch_limit = scratch_limit(&limits);
        let (mut band_width, mut band_rows) = composite_band_size(width, tile_work);
        let filtered = !program.filters.stages.is_empty();
        if filtered {
            if limits.max_compute_workgroup_size_x < 64 {
                return Err("The GPU cannot run the neighbourhood filter workgroups.".into());
            }

            if tile_work == 0 {
                band_rows = height.min(256);
            }
            let shared = self.shared_test_kernels;
            self.filter_gpu.get_or_insert_with(|| NeighbourhoodGpu::for_device(device, shared));
        }
        let (pipeline, prepare) =
            self.pipelines().get(device, &self.pipeline_layout, program, self.asynchronous, &self.compiles)?.ok_or(GPU_PIPELINES_PENDING)?;
        let coverage =
            if banded.coverage { self.uniform_coverage.clone() } else { self.coverage_buffer(device, program.coverage.as_ref().map(|(map, _)| map))? };
        let (surface, vertices) = match &program.surface {
            Some((mesh, gbuf)) if banded.surface => {
                validate_triangle_grid(gbuf)?;
                if program.needs_surface && gbuf.bary.len() != gbuf.tri.len() {
                    return Err("The UV surface is missing barycentric data.".into());
                }

                let vertices = if program.needs_surface { Self::surface_vertices(device, mesh)? } else { self.default_vertices.clone() };
                (self.default_surface.clone(), vertices)
            }
            _ => self.surface_inputs(device, queue, program)?,
        };
        self.set_grids(ts, program.surface.iter().map(|(_, gbuf)| gbuf).chain(program.coverage.iter().map(|(map, _)| map)).map(Arc::downgrade));
        let baked = if banded.bake { self.default_baked.clone() } else { self.baked_input(device, queue, ts, program.baked.as_ref())? };
        let curvature = self.curvature_inputs(device, queue, ts, program, &baked)?;

        // P2: a generator's micro details, texture or grunge need P2's bindings, which come with the curvature levels
        let reads_p2 = program.operations.iter().any(|op| (FIRST_GENERATOR..generator_p3a::GENERATOR_KIND_OPCODE).contains(&op.ids[1]) && op.uv[3] != 0.0);
        if reads_p2 && self.default_micro_maps.is_none() {
            return Err("A generator's texture, grunge or Micro Details exceed the GPU adapter's binding limits.".into());
        }

        // P2: the micro detail maps, and the detail sizes of each micro curvature
        let micro = generator_p2::MicroGpu::maps(&mut self.micro, (device, queue), (ts, self.default_micro_maps.is_some()), program, (&baked, &captures))?;
        if let Some(bakes) = micro.as_ref().and_then(|maps| maps.level_bakes()) {
            let sets = bakes.map(|bake| self.curvature_levels(device, queue, program, bake)).collect::<Result<Vec<_>, _>>()?;
            if let (Some(gpu), Some(maps)) = (&self.micro, &micro) {
                gpu.store_levels(device, queue, maps, &sets)?;
            }
        }
        let micro_maps = micro.as_ref().map(|maps| maps.maps.clone()).or_else(|| self.default_micro_maps.clone());
        let micro_levels =
            micro.as_ref().and_then(|maps| maps.levels().cloned()).or_else(|| self.curvature.as_ref().map(|curvature| curvature.empty.image.clone()));
        let id_bake = self.id_bake_input(device, queue, ts, program.id_bake.as_ref())?;

        // P3b: the whole-map generator fields, one array layer each
        let generator_fields = match &mut self.generator_fields {
            Some(fields) => Some(fields.fields((device, queue), (ts, program.mask_preview), &program.p3b_fields, program.udim_layout.as_ref(), &surface)?),
            None if !program.p3b_fields.requests.is_empty() => return Err("The GPU adapter cannot bind the whole-map generator fields.".into()),
            None => None,
        };
        let [id_width, id_height] = program.id_bake.as_ref().map_or([0; 2], |id| id.size);
        let bake_words = program.baked.as_ref().map_or([0; 2], BakedInputs::uniform_words);
        let mut words_per_pixel = 0;
        let copies = DisplayKind::ALL.map(|kind| {
            if !program.writes_display(kind) {
                return None;
            }

            // A flatten capture writes four f32 per texel
            let bytes_per_texel = if program.capture.is_some() { CAPTURE_BYTES_PER_TEXEL } else { kind.bytes_per_texel() as u32 };
            let offset = words_per_pixel;
            words_per_pixel += u64::from(bytes_per_texel / 4);
            Some((offset, bytes_per_texel))
        });

        // A wrapping stage's fields extend past the set's edges (FilterPlan::wraps)
        let wraps = program.filters.wraps();
        let field_area = |width: u32, rows: u32| {
            let side = |pixels: u32, limit: u32| {
                let side = (pixels << shift).saturating_add(halo.saturating_mul(2));
                if wraps { side } else { side.min(limit) }
            };
            u64::from(side(width, source_size.0)) * u64::from(side(rows, source_size.1))
        };
        let band_area = |width: u32, rows: u32| u64::from(width.next_multiple_of(64) * rows);
        let display_words = |width, rows| band_area(width, rows) * words_per_pixel;
        let texel_words = program.filters.field_words();
        let group_start = |width, rows| display_words(width, rows) + program.filters.words(field_area(width, rows), texel_words);
        let required = |width, rows| (group_start(width, rows) + program.groups.words(band_area(width, rows))) * 4;
        let filter_work: u64 =
            program.filters.stages.iter().map(|stage| stage.filter.map_or(1, NeighbourhoodFilter::work_per_texel) + if stage.cell > 1 { 6 } else { 0 }).sum();

        // Reserve stripe scratch for the whole-set pre-pass before sizing the bands
        let whole = whole.map(|whole| WholeSetPass::plan(whole, (region, shift), source_size, halo, wraps, texel_words, program.filters.stages.len()));
        let whole_bytes = whole.as_ref().map_or(0, WholeSetPass::result_bytes);
        if whole_bytes >= scratch_limit {
            return Err("The whole-set filter results exceed the adapter's working memory limit.".into());
        }

        let scratch_limit = scratch_limit - whole_bytes;
        let whole = whole.map(|whole| whole.with_stripes(scratch_limit)).transpose()?;

        // Use the CPU when stripes would compute separate Color Match averages
        if let Some(whole) = &whole
            && whole.stripe_rows < whole.region[3] - whole.region[1]
            && whole
                .stages
                .stages
                .iter()
                .filter_map(|&stage| program.filters.stages.get(stage)?.filter)
                .any(crate::gpu_neighbourhood::gather::reads_whole_set_mean)
        {
            return Err("Color Match's Average over a set that needs stripes uses CPU compositing.".into());
        }

        // A filtered band includes its source halo. Folder snapshots use only its output area
        while required(band_width, band_rows) > scratch_limit {
            if band_width == 1 && band_rows == 1 {
                return Err("Composite inputs for one GPU texel exceed the adapter's working memory limit.".into());
            }

            if band_width >= band_rows {
                band_width = band_width.div_ceil(2);
            } else {
                band_rows = band_rows.div_ceil(2);
            }
        }
        let pitch = band_width.next_multiple_of(64);

        // A costly update submits its bands in parts of the submission budget
        let update_work = (u64::from(width) * u64::from(height)).saturating_mul(tile_work);
        let submit_budget = if grouped || filtered || band_width < width || band_rows < ROWS || update_work > MAX_TILE_WORK_PER_SUBMISSION {
            MAX_TILE_WORK_PER_SUBMISSION
        } else {
            u64::MAX
        };
        let area = pitch * band_rows;
        let stride = u64::from(area) * 4;
        let field_base = (display_words(band_width, band_rows)) as u32;
        let group_base = group_start(band_width, band_rows) as u32;

        // The whole-set results follow the larger of the bands' and the pre-pass's working space
        let working = whole.as_ref().map_or(0, WholeSetPass::stripe_bytes).max(required(band_width, band_rows));
        let whole_base = u32::try_from(working / 4).map_err(|_| "The GPU working memory exceeds 32-bit word addressing.")?;

        // Reuse cleared scratch only within four times the new working size
        let size = working + whole_bytes;
        let scratch = match &self.scratch {
            Some(buffer) if buffer.size() >= size && buffer.size() / 4 <= size => {
                let mut clear = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_composite_clear") });
                clear.clear_buffer(buffer, 0, Some(size));
                queue.submit([clear.finish()]);
                buffer.clone()
            }
            _ => {
                self.scratch = None;
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("tc_composite_scratch"),
                    size,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                self.scratch = Some(buffer.clone());
                buffer
            }
        };
        self.update_bytes = [size, 0];
        let atlas = self.tile_atlas(device, queue, ts, program)?;
        let tile_images = atlas.map(|atlas| atlas.view.clone());
        let (operations, lookup) =
            if program.tile_patterns.is_empty() && program.ramp_words.is_empty() && program.geometry.words.is_empty() && program.material_images.is_empty() {
                (Cow::Borrowed(program.operations.as_slice()), self.lookup.clone())
            } else {
                let mut words = texturecraft_texel::srgb_lut().map(u32::from).to_vec();
                words.extend(&program.ramp_words);
                let geometry_start = words.len();
                words.extend(&program.geometry.words);
                let offsets = program.tile_patterns.append_words(&mut words, atlas);
                let (images, decals) = program.material_images.append_words(&mut words, atlas, program.surface.is_some());

                // Side-table words that name an image hold its record offset (`pack_image`)
                for &(word, image) in &program.image_words {
                    let at = LOOKUP_WORDS as usize + word as usize;
                    words[at] = images.get(image as usize).copied().unwrap_or(u32::MAX);
                }

                // The environment's diffuse light, late-bound (`reserve_environment`)
                if let Some(LateEnvironment { word, words: Some(light), .. }) = &program.environment {
                    let at = LOOKUP_WORDS as usize + *word as usize;
                    words[at..at + ENVIRONMENT_WORDS].copy_from_slice(light);
                }
                let limits = device.limits();

                // The operation stores the offset as an exactly represented float
                if ((!offsets.is_empty() || !decals.is_empty()) && words.len() >= 1 << 24)
                    || (words.len() * 4) as u64 > limits.max_storage_buffer_binding_size.min(limits.max_buffer_size)
                {
                    return Err("Procedural settings exceed the GPU parameter buffer limit.".into());
                }

                let mut operations = program.operations.clone();
                for op in operations.iter_mut().filter(|op| op.constraints[0] != 0) {
                    let row = (op.constraints[0] - 1) as usize;
                    op.constraints[0] =
                        u32::try_from(geometry_start + row * program.geometry.stride).map_err(|_| "The GPU geometry mask offset is too large.")?;
                }
                for op in operations.iter_mut().filter(|op| op.ids[1] == TILE_GENERATOR_OPCODE) {
                    let index = op.high[3] as usize;
                    op.high[3] = *offsets.get(index).ok_or("A Tile Generator operation has no settings.")? as f32;
                }
                for op in &mut operations {
                    if op.ids[1] == IMAGE_SOURCE_OPCODE {
                        op.ids[2] = *images.get(op.ids[2] as usize).ok_or("An image source has no binding.")?;
                    }

                    // Placed planars and warps (the first of P1's selectors) read their frame record
                    if op.procedural[3] == DECAL_PROJECTION || op.procedural[3] == packages::PROJECTION_SELECTORS.start {
                        op.uv[0] = *decals.get(op.uv[0] as usize).ok_or("A decal has no frame.")? as f32;
                    }
                }
                let lookup = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("tc_composite_tile_patterns"),
                    contents: bytemuck::cast_slice(&words),
                    usage: wgpu::BufferUsages::STORAGE,
                });
                (Cow::Owned(operations), lookup)
            };
        let tile_images = tile_images.as_ref().unwrap_or(&self.default_tile_images);
        let brush_alpha = program.brush_alpha.as_ref().unwrap_or(&self.default_brush_alpha);
        let brush_stencil = program.brush_stencil.as_ref().unwrap_or(&self.default_brush_stencil);
        let empty_operation = Operation::zeroed();
        let limits = device.limits();
        if (operations.len() * size_of::<Operation>()) as u64 > limits.max_storage_buffer_binding_size.min(limits.max_buffer_size) {
            return Err("The layer program exceeds the adapter's storage-buffer limit".into());
        }

        let ops = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("tc_composite_operations"),
            contents: if operations.is_empty() { bytemuck::bytes_of(&empty_operation) } else { bytemuck::cast_slice(operations.as_ref()) },
            usage: wgpu::BufferUsages::STORAGE,
        });

        // The memory retry's halved window; a texel whose paint it cannot hold takes what the device binds
        let device_words = max_paint_words(&limits);
        let mut max_words = device_words.min(self.paint_word_limit.unwrap_or(usize::MAX));

        // Without padding or filter stages, base_content reads only the display texels
        let sampled = (shift, shift > 0 && halo == 0 && program.filters.stages.is_empty());

        // Allow padding beyond the filter halo and one neighbor row for interpolation or slopes
        let reach = halo.saturating_add(radius).saturating_add(1);
        let inputs_fit = |chunk| !banded.any() || banded.fit(&limits, program, source_size.1, input_rows(chunk, shift, reach, source_size.1));
        let windows = match paint_windows(program, region, source_size, sampled, halo, max_words, &inputs_fit) {
            Err(_) if max_words < device_words => {
                max_words = device_words;
                paint_windows(program, region, source_size, sampled, halo, max_words, &inputs_fit)?
            }
            windows => windows?,
        };
        self.largest_paint_words = windows.iter().map(|&(_, _, words)| words).max().unwrap_or(0);

        // The band uniform: the positional words, the field layout and the package vec4s
        let band_values =
            |(width, rows, top, left): (u32, u32, u32, u32), [paint_x, paint_y, paint_columns, paint_rows]: [u32; 4], field_rect: [u32; 4], field_base: u32| {
                let mut values = [0; packages::UNIFORM_WORDS];
                values[..packages::FIELD_LAYOUT].copy_from_slice(&[
                    width,
                    rows,
                    top,
                    area,
                    source_size.0,
                    source_size.1,
                    1 << shift,
                    u32::from(program.glossiness),
                    program.layer_count,
                    pitch,
                    program.display_outputs,
                    left,
                    u32::from(program.coverage.is_some()),
                    source_size.0.div_ceil(32),
                    radius,
                    u32::from(program.needs_surface)
                        | (u32::from(program.baked.is_some()) << 1)
                        | (u32::from(program.brush_stencil.is_some()) << 2)
                        | (u32::from(!program.geometry.words.is_empty()) << 3)
                        | (u32::from(program.mix_baked_ao) << 4),
                    paint_x,
                    paint_y,
                    paint_columns,
                    paint_rows,
                    field_rect[0],
                    field_rect[1],
                    field_rect[2],
                    field_rect[3],
                    field_base,
                    group_base,
                    program.groups.words_per_level,
                    program.groups.channels,
                    0,
                    0,
                    field_rect[2],
                    field_rect[3],
                    id_width,
                    id_height,
                    bake_words[0],
                    bake_words[1],
                    0,
                    0,
                    0,
                    program.mask_layer,
                    0,
                    0,
                    0,
                    0,
                ]);

                // The prepare pass sets the third layout word to its input operation
                values[packages::FIELD_LAYOUT..packages::FIELD_LAYOUT + 2].copy_from_slice(&[texel_words, u32::from(texel_words > FIELD_WORDS)]);
                packages::write_band_uniform(program, &mut values);
                values
            };
        let make_bindings = |values: &[u32], paint: &wgpu::Buffer, band: Option<&BandInputs>| {
            let coverage = band.and_then(|band| band.coverage.as_ref()).unwrap_or(&coverage);
            let surface = band.and_then(|band| band.surface.as_ref()).unwrap_or(&surface);
            let baked = band.and_then(|band| band.baked.as_ref()).unwrap_or(&baked);
            let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("tc_composite_band"),
                contents: bytemuck::cast_slice(values),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let mut entries = [
                wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: ops.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: lookup.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: scratch.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 4, resource: paint.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 5, resource: coverage.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(surface) },
                wgpu::BindGroupEntry { binding: 7, resource: vertices.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(baked) },
                wgpu::BindGroupEntry { binding: 9, resource: wgpu::BindingResource::TextureView(brush_alpha) },
                wgpu::BindGroupEntry { binding: 10, resource: wgpu::BindingResource::TextureView(tile_images) },
                wgpu::BindGroupEntry { binding: 11, resource: wgpu::BindingResource::TextureView(&brush_stencil.image) },
                wgpu::BindGroupEntry { binding: 12, resource: brush_stencil.uniforms.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 13, resource: wgpu::BindingResource::TextureView(curvature.as_ref().map_or(baked, |levels| &levels.image)) },
                wgpu::BindGroupEntry {
                    binding: 14,
                    resource: curvature.as_ref().map_or_else(|| lookup.as_entire_binding(), |levels| levels.layout.as_entire_binding()),
                },
                wgpu::BindGroupEntry { binding: 15, resource: wgpu::BindingResource::TextureView(id_bake.as_ref().unwrap_or(baked)) },
            ];
            let mut count = if curvature.is_some() { 15 } else { 13 };
            if id_bake.is_some() {
                entries.swap(count, 15);
                count += 1;
            }
            let mut entries = entries[..count].to_vec();

            // P2: the micro detail maps, bound with the curvature levels
            if let (Some(maps), Some(levels)) = (micro_maps.as_ref().filter(|_| curvature.is_some()), &micro_levels) {
                entries.push(wgpu::BindGroupEntry { binding: 16, resource: wgpu::BindingResource::TextureView(maps) });
                entries.push(wgpu::BindGroupEntry { binding: 18, resource: wgpu::BindingResource::TextureView(levels) });
            }

            // P3b: the whole-map generator fields
            if let Some(fields) = &generator_fields {
                entries.push(wgpu::BindGroupEntry { binding: 17, resource: wgpu::BindingResource::TextureView(fields) });
            }
            if self.underlay_binding {
                let buffer = underlay.as_ref().unwrap_or(&lookup);
                entries.push(wgpu::BindGroupEntry { binding: 19, resource: buffer.as_entire_binding() });
            }
            let (carried_scalars, carried_colors) =
                program.brush_carried.as_ref().map_or((&self.default_carried, &self.default_carried), |carried| (&carried.scalars, &carried.colors));
            entries.push(wgpu::BindGroupEntry { binding: 20, resource: wgpu::BindingResource::TextureView(carried_scalars) });
            entries.push(wgpu::BindGroupEntry { binding: 21, resource: wgpu::BindingResource::TextureView(carried_colors) });
            device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("tc_composite_band"), layout: &self.bindings, entries: &entries })
        };
        let mut packed = Vec::new();
        let mut pending_bytes = 0;
        let mut last_submission = None;
        let make_encoder = || device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_composite") });
        let submit = |encoder: wgpu::CommandEncoder, bounds: CompositeRegion, submitted: &mut Option<CompositeRegion>| {
            let submission = queue.submit([encoder.finish()]);
            *submitted = Some(submitted.map_or(bounds, |region| region.union(bounds)));
            submission
        };

        // Evaluate each whole-set stack once in shared stripe scratch before the bands read its results
        if let (Some(whole), Some(prepare), Some(kernels)) = (&whole, &prepare, &self.filter_gpu) {
            let [x0, y0, x1, y1] = whole.region;
            let fields = program.filters.stages.len() as u32;
            let paint_limit = (max_words * 4) as u64;

            // Pack and upload a paint window, after submitting what reads the previous one
            let upload = |window: &CompositePaintWindow,
                          words: usize,
                          encoder: &mut wgpu::CommandEncoder,
                          (buffer, packed): (&mut Option<wgpu::Buffer>, &mut Vec<u32>)| {
                queue.submit([std::mem::replace(encoder, make_encoder()).finish()]);
                window.pack(&program.paint, words, packed);
                let bytes = (words * 4) as u64;
                let paint = match buffer {
                    Some(paint) if paint.size() >= bytes => paint,
                    _ => buffer.insert(device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("tc_composite_paint"),
                        size: bytes.next_power_of_two().min(paint_limit),
                        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    })),
                };
                queue.write_buffer(paint, 0, bytemuck::cast_slice(packed));
            };
            for top in (y0..y1).step_by(whole.stripe_rows as usize) {
                let rows = whole.stripe_rows.min(y1 - top);
                let mut encoder = make_encoder();

                // Split the stripe by source chunk only when a shared paint window exceeds the budget
                let (low, high) = whole.paint_window(source_size, top, rows);
                let stripe_window = CompositePaintWindow::covering(low, high, [source_size.0, source_size.1], &program.paint);
                let paint_words = pre_pass_paint_words(max_words);
                let stripe_words = stripe_window.words(&program.paint, paint_words);
                if let Some(words) = stripe_words {
                    self.largest_paint_words = self.largest_paint_words.max(words);
                    upload(&stripe_window, words, &mut encoder, (&mut self.paint_upload, &mut packed));
                }
                for pass in &whole.stages.passes {
                    let field_rect = whole.field_rect(pass, top, rows);
                    let set_bounds = field_bounds(field_rect, source_size);
                    let field_words = field_rect[2] * field_rect[3] * texel_words;
                    let offset = |slot: u32| pass.slot(slot, fields) * field_words;
                    let values = |paint_params: [u32; 4]| {
                        let mut values = band_values((0, 0, 0, 0), paint_params, field_rect, 0);
                        values[packages::WHOLE_COMPACT..packages::WHOLE_COMPACT + 4].copy_from_slice(&pass.compact(fields));
                        values
                    };
                    let (source_width, source_rows) =
                        if tile_work == 0 { (field_rect[2], field_rect[3]) } else { composite_band_size(field_rect[2], tile_work) };
                    let mut work = 0u64;
                    for &output in &pass.stages {
                        let stage = &program.filters.stages[output];

                        // P8: a level stage runs only where a block of its tile scale lies, on its base stage's field
                        if !udim::runs_over(program.udim_layout.as_ref(), stage.level, field_rect, (source_size, wraps)) {
                            continue;
                        }

                        let reuses_field = udim::reuses_base_field(&program.filters.stages, output);
                        let direct = stage.filter.is_none() && stage.cell == 1;
                        let slot = if direct { output as u32 } else { fields };
                        let stage_values = |paint_params: [u32; 4]| {
                            let mut source = values(paint_params);
                            source[25..28].copy_from_slice(&[slot, stage.layer, stage.preceding]);
                            source[packages::FIELD_LAYOUT + 2] = stage.input;
                            source[packages::FIELD_LAYOUT + 3] = u32::from(wraps) | stage.input_kind | stage.view | if stage.input2 != 0 { INPUT2 } else { 0 };

                            // A second input source (operation plus one), the mask views
                            source[38] = stage.input2;
                            source[packages::MASK_VIEW..packages::MASK_VIEW + 4].copy_from_slice(&stage.mask_view);
                            source
                        };
                        let source_rows_total = if reuses_field { 0 } else { field_rect[3] };
                        let mut chunks: Vec<[u32; 4]> = (0..source_rows_total)
                            .step_by(source_rows as usize)
                            .flat_map(|y| {
                                (0..field_rect[2])
                                    .step_by(source_width as usize)
                                    .map(move |x| [x, y, source_width.min(field_rect[2] - x), source_rows.min(field_rect[3] - y)])
                            })
                            .rev()
                            .collect();
                        while let Some(chunk @ [x, y, columns, chunk_rows]) = chunks.pop() {
                            let paint_params = if stripe_words.is_some() {
                                stripe_window.params()
                            } else {
                                // The chunk's own paint, split in two while it does not fit
                                let (low, high) = chunk_paint(field_rect, chunk, source_size, wraps);
                                let window = CompositePaintWindow::covering(low, high, [source_size.0, source_size.1], &program.paint);
                                let Some(words) = window.words(&program.paint, paint_words) else {
                                    if chunk_rows < 2 {
                                        return Err("Paint inputs of the whole-set filter exceed the adapter's buffer limit.".into());
                                    }

                                    let half = chunk_rows / 2;
                                    chunks.extend([[x, y + half, columns, chunk_rows - half], [x, y, columns, half]]);
                                    continue;
                                };

                                self.largest_paint_words = self.largest_paint_words.max(words);
                                upload(&window, words, &mut encoder, (&mut self.paint_upload, &mut packed));
                                #[cfg(all(test, not(target_arch = "wasm32")))]
                                PRE_PASS_CHUNK_WINDOWS.set(PRE_PASS_CHUNK_WINDOWS.get() + 1);
                                work = 0;
                                window.params()
                            };
                            let work_here = u64::from(columns).saturating_mul(u64::from(chunk_rows)).saturating_mul(tile_work);
                            if work > 0 && work.saturating_add(work_here) > MAX_TILE_WORK_PER_SUBMISSION {
                                queue.submit([std::mem::replace(&mut encoder, make_encoder()).finish()]);
                                work = 0;
                            }
                            let mut source = stage_values(paint_params);
                            source[28..32].copy_from_slice(&chunk);
                            let paint = self.paint_upload.as_ref().ok_or("paint upload buffer is missing")?;
                            let source_bindings = make_bindings(&source, paint, None);
                            let mut compute =
                                encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("tc_whole_set_source"), timestamp_writes: None });
                            compute.set_pipeline(prepare);
                            compute.set_bind_group(0, &source_bindings, &[]);
                            compute.dispatch_workgroups(columns.div_ceil(WORKGROUP), chunk_rows.div_ceil(WORKGROUP), 1);
                            drop(compute);
                            work = work.saturating_add(work_here);
                        }
                        let region = NeighbourhoodRegion {
                            rect: field_rect,
                            original: offset(fields),
                            blur: pass.blur(fields, offset),
                            output: offset(output as u32),
                            field_words: texel_words,
                            input: stage.input_bits(texel_words),
                            wrap: stage.wrap,
                            bounds: set_bounds,
                        };

                        // Chunk row gathers to stay within the submission budget
                        queue.submit([std::mem::replace(&mut encoder, make_encoder()).finish()]);
                        work = 0;
                        if reuses_field && direct {
                            let field = (field_rect[2], field_rect[3]);
                            kernels.encode_copy(
                                device,
                                &mut encoder,
                                &scratch,
                                (region.original, field.0, [0; 2]),
                                (region.output, field.0, 0),
                                [field.0, field.1],
                                texel_words,
                            );
                        }
                        let _budget = kernels.budget(queue, stage.filter.map_or(1, NeighbourhoodFilter::work_per_texel), pre_pass_budget());
                        if stage.cell > 1 {
                            let target = if stage.filter.is_some() { region.original } else { region.output };
                            kernels.encode_cells(device, &mut encoder, &scratch, NeighbourhoodRegion { output: target, ..region }, stage.cell);
                        }
                        if let Some(filter) = stage.filter {
                            kernels.encode(device, &mut encoder, &scratch, region, filter);
                        }
                    }

                    // The stripe's rows of the pass's outputs, from their fields into the results
                    let from = [(x0 as i32 - field_rect[0] as i32) as u32, (top as i32 - field_rect[1] as i32) as u32];
                    for &output in &pass.outputs {
                        let index = whole.stages.outputs.iter().position(|&own| own == output).ok_or("A whole-set output has no result.")?;
                        let result = whole.result_base(whole_base, index);
                        kernels.encode_copy(
                            device,
                            &mut encoder,
                            &scratch,
                            (offset(output as u32), field_rect[2], from),
                            (result, x1 - x0, top - y0),
                            [x1 - x0, rows],
                            texel_words,
                        );
                    }
                    queue.submit([std::mem::replace(&mut encoder, make_encoder()).finish()]);
                }
            }
        }
        for (chunk, window, words) in windows {
            // The chunk's paint and banded inputs stay resident until its submission runs
            let input_band = input_rows(chunk, shift, reach, source_size.1);
            let paint_bytes = (words * 4) as u64;
            let bytes = paint_bytes + if banded.any() { banded.bytes(program, source_size.1, input_band) } else { 0 };
            window.pack(&program.paint, words, &mut packed);
            let [paint_x, paint_y, paint_columns, paint_rows] = window.params();
            if pending_bytes + bytes > (max_words * 4) as u64 {
                #[cfg(all(test, not(target_arch = "wasm32")))]
                super::UPLOAD_WAITS.set(super::UPLOAD_WAITS.get() + 1);
                device.poll(wgpu::PollType::Wait { submission_index: last_submission.take(), timeout: None }).map_err(|e| e.to_string())?;
                pending_bytes = 0;
            }

            // The paint buffer holds the paint alone; the banded inputs have buffers of their own
            let upload_size = paint_bytes.max(4).next_power_of_two().min((max_words * 4) as u64);
            if self.paint_upload.as_ref().is_none_or(|buffer| buffer.size() < paint_bytes) {
                self.paint_upload = Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("tc_composite_paint"),
                    size: upload_size,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            let paint = self.paint_upload.as_ref().ok_or("paint upload buffer is missing")?;
            queue.write_buffer(paint, 0, bytemuck::cast_slice(&packed));

            // Tiling: this chunk's rows of the inputs the device cannot hold whole
            let band_inputs = if banded.any() { Some(banded.upload(gpu, program, source_size.1, input_band)?) } else { None };
            let mut encoder = make_encoder();
            let mut work = 0u64;
            let mut bounds: Option<CompositeRegion> = None;
            let bands = (chunk.min[1]..chunk.max[1])
                .step_by(band_rows as usize)
                .flat_map(|top| (chunk.min[0]..chunk.max[0]).step_by(band_width as usize).map(move |left| (left, top)));
            for (left, top) in bands {
                let width = band_width.min(chunk.max[0] - left);
                let rows = band_rows.min(chunk.max[1] - top);
                let source_work = u64::from(width).saturating_mul(u64::from(rows)).saturating_mul(tile_work);
                let band_work = source_work.saturating_add(field_area(width, rows).saturating_mul(filter_work));
                if let Some(written) = bounds.take_if(|_| work.saturating_add(band_work) > submit_budget) {
                    let previous = std::mem::replace(&mut encoder, make_encoder());
                    submit(previous, written, submitted);
                    work = 0;
                }
                let field = CompositeRegion { min: [left << shift, top << shift], max: [(left + width) << shift, (top + rows) << shift] }.expanded(halo);
                let mut field_rect =
                    [field.min[0], field.min[1], field.max[0].min(source_size.0) - field.min[0], field.max[1].min(source_size.1) - field.min[1]];
                if wraps {
                    // The whole halo on every side; the origin can lie below zero (i32 bits)
                    let start = |pixel: u32| (i64::from(pixel << shift) - i64::from(halo)) as i32 as u32;
                    field_rect = [start(left), start(top), (width << shift).saturating_add(halo * 2), (rows << shift).saturating_add(halo * 2)];
                }

                // Only wrapping stages may sample field-local texels across a set edge
                let set_bounds = field_bounds(field_rect, source_size);
                let mut values = band_values((width, rows, top, left), [paint_x, paint_y, paint_columns, paint_rows], field_rect, field_base);
                BandInputs::write_uniform(band_inputs.as_ref().map_or(BandInputs::WHOLE, |band| band.words), &mut values);
                if let Some(whole) = &whole {
                    whole.write_uniform(&mut values, whole_base);
                }
                let bindings = |values: &[u32]| make_bindings(values, paint, band_inputs.as_ref());
                if let (Some(prepare), Some(kernels)) = (&prepare, &self.filter_gpu) {
                    let fields = program.filters.stages.len() as u32;
                    let field_words = field_rect[2] * field_rect[3] * texel_words;
                    let offset = |slot| field_base + slot * field_words;
                    let (source_width, source_rows) =
                        if tile_work == 0 { (field_rect[2], field_rect[3]) } else { composite_band_size(field_rect[2], tile_work) };
                    for (output, stage) in program.filters.stages.iter().enumerate() {
                        // The whole-set pre-pass evaluated this stage for the bands
                        if whole.as_ref().is_some_and(|whole| whole.stages.stages.contains(&output)) {
                            continue;
                        }

                        // P8: a level stage runs only where a block of its tile scale lies, on its base stage's field
                        if !udim::runs_over(program.udim_layout.as_ref(), stage.level, field_rect, (source_size, wraps)) {
                            continue;
                        }

                        let reuses_field = udim::reuses_base_field(&program.filters.stages, output);
                        let mut source = values;
                        let direct = stage.filter.is_none() && stage.cell == 1;
                        let slot = if direct { output as u32 } else { fields };
                        source[25..28].copy_from_slice(&[slot, stage.layer, stage.preceding]);
                        source[packages::FIELD_LAYOUT + 2] = stage.input;

                        // Periodic copies extend beyond the set while stage bounds preserve seams
                        source[packages::FIELD_LAYOUT + 3] = u32::from(wraps) | stage.input_kind | stage.view | if stage.input2 != 0 { INPUT2 } else { 0 };

                        // A second input source (operation plus one), the mask views
                        source[38] = stage.input2;
                        source[packages::MASK_VIEW..packages::MASK_VIEW + 4].copy_from_slice(&stage.mask_view);
                        if let Some((channel, first, cut)) = stage.anchor {
                            source[36..39].copy_from_slice(&[channel_slot(channel), first, cut]);
                            source[40..43].copy_from_slice(&channel.default_value().map(f32::to_bits));
                        }
                        let source_chunks = if reuses_field { 0 } else { field_rect[3] };
                        for y in (0..source_chunks).step_by(source_rows as usize) {
                            for x in (0..field_rect[2]).step_by(source_width as usize) {
                                let columns = source_width.min(field_rect[2] - x);
                                let rows = source_rows.min(field_rect[3] - y);
                                let work_here = u64::from(columns).saturating_mul(u64::from(rows)).saturating_mul(tile_work);
                                if work > 0 && work.saturating_add(work_here) > submit_budget {
                                    let previous = std::mem::replace(&mut encoder, make_encoder());
                                    last_submission = Some(match bounds.take() {
                                        Some(written) => submit(previous, written, submitted),
                                        None => queue.submit([previous.finish()]),
                                    });
                                    work = 0;
                                }
                                source[28..32].copy_from_slice(&[x, y, columns, rows]);
                                let source_bindings = bindings(&source);
                                let mut pass =
                                    encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("tc_spatial_source"), timestamp_writes: None });
                                pass.set_pipeline(prepare);
                                pass.set_bind_group(0, &source_bindings, &[]);
                                pass.dispatch_workgroups(columns.div_ceil(WORKGROUP), rows.div_ceil(WORKGROUP), 1);
                                work = work.saturating_add(work_here);
                            }
                        }
                        let region = NeighbourhoodRegion {
                            rect: field_rect,
                            original: offset(fields),
                            blur: [offset(fields + 1), offset(fields + 2)],
                            output: offset(output as u32),
                            field_words: texel_words,
                            input: stage.input_bits(texel_words),
                            wrap: stage.wrap,
                            bounds: set_bounds,
                        };
                        if reuses_field && direct {
                            let field = (field_rect[2], field_rect[3]);
                            kernels.encode_copy(
                                device,
                                &mut encoder,
                                &scratch,
                                (region.original, field.0, [0; 2]),
                                (region.output, field.0, 0),
                                [field.0, field.1],
                                texel_words,
                            );
                        }
                        if stage.cell > 1 {
                            let target = if stage.filter.is_some() { region.original } else { region.output };
                            kernels.encode_cells(device, &mut encoder, &scratch, NeighbourhoodRegion { output: target, ..region }, stage.cell);
                        }
                        if let Some(filter) = stage.filter {
                            kernels.encode(device, &mut encoder, &scratch, region, filter);
                        }
                    }
                }
                let bindings = bindings(&values);
                {
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("tc_composite"), timestamp_writes: None });
                    pass.set_pipeline(&pipeline);
                    pass.set_bind_group(0, &bindings, &[]);
                    pass.dispatch_workgroups(width.div_ceil(WORKGROUP), rows.div_ceil(WORKGROUP), 1);
                }
                for (texture, copy) in textures.iter().copied().zip(copies) {
                    let Some((offset, bytes_per_texel)) = copy else { continue };
                    encoder.copy_buffer_to_texture(
                        wgpu::TexelCopyBufferInfo {
                            buffer: &scratch,
                            layout: wgpu::TexelCopyBufferLayout { offset: stride * offset, bytes_per_row: Some(pitch * bytes_per_texel), rows_per_image: None },
                        },
                        wgpu::TexelCopyTextureInfo { origin: wgpu::Origin3d { x: left, y: top - output_top, z: 0 }, ..texture.as_image_copy() },
                        wgpu::Extent3d { width, height: rows, depth_or_array_layers: 1 },
                    );
                }
                let band = CompositeRegion { min: [left, top], max: [left + width, top + rows] };
                bounds = Some(bounds.map_or(band, |region| region.union(band)));
                work = work.saturating_add(band_work);
            }
            if let Some(written) = bounds {
                last_submission = Some(submit(encoder, written, submitted));
            }
            pending_bytes += bytes;
        }
        self.update_bytes[1] = self.paint_upload.as_ref().map_or(0, wgpu::Buffer::size);
        Ok(())
    }

    /// Whether `program`'s pipelines are compiled; starts compiling them otherwise (on worker
    /// threads when [`Self::set_asynchronous_compile`] is on). An error when their compile failed.
    pub(crate) fn pipelines_ready(&mut self, device: &wgpu::Device, program: &CompositeProgram) -> Result<bool, String> {
        if program.underlay.is_some() && !self.underlay_binding {
            return Err("The GPU cannot bind a CPU material underlay.".into());
        }

        let poll = |compositor: &Self| {
            compositor
                .pipelines()
                .get(device, &compositor.pipeline_layout, program, compositor.asynchronous, &compositor.compiles)
                .map(|pipelines| pipelines.is_some())
        };
        let result = poll(self);
        if !self.pipelines().retry_viewport_compile(program, &result) {
            return result;
        }

        log::warn!("GPU viewport pipeline compilation ran out of memory, freeing cached GPU inputs and retrying");
        self.release_all_inputs();
        let retry = poll(self);
        self.pipelines().retry_viewport_compile(program, &retry);
        retry
    }

    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn simulate_viewport_compile_oom(&mut self, program: &CompositeProgram) -> Option<()> {
        self.pipelines().simulate_viewport_compile_oom(program)
    }

    /// Start compiling `program`'s pipelines on worker threads without compositing.
    pub(crate) fn prewarm(&mut self, device: &wgpu::Device, program: &CompositeProgram) {
        self.pipelines().prewarm(device, &self.pipeline_layout, program, &self.compiles);
    }

    /// Remember the pipeline variant of texture set `ts`'s viewport program
    pub(crate) fn remember_variant(&mut self, ts: usize, program: &CompositeProgram) {
        self.pipelines().remember(ts, program);
    }

    /// Forget every set's remembered variant (the sets were replaced)
    pub(crate) fn forget_variants(&mut self) {
        self.pipelines().forget();
    }

    /// Start compiling the variant a live clone or smudge stroke on texture set `ts` needs
    /// (true once compiled)
    pub(crate) fn prewarm_pickup(&mut self, device: &wgpu::Device, ts: usize) -> bool {
        self.pipelines().prewarm_pickup(device, &self.pipeline_layout, ts, &self.compiles)
    }

    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn has_pickup_variant(&self, ts: usize) -> bool {
        self.pipelines().has_pickup_variant(ts)
    }

    /// [`Self::compose`] whole, compiling new pipelines in place even when they otherwise compile
    /// on worker threads: for work that cannot wait for them (a brush's pickup source)
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) fn compose_now(
        &mut self,
        gpu: (&wgpu::Device, &wgpu::Queue),
        program: &CompositeProgram,
        target: (usize, (u32, u32)),
        textures: &[&wgpu::Texture],
    ) -> Result<(), String> {
        let asynchronous = std::mem::replace(&mut self.asynchronous, false);
        let result = self.compose(gpu, program, (target.0, target.1, 0, None), textures, &mut None);
        self.asynchronous = asynchronous;
        result
    }

    /// Compile new pipelines on worker threads (the app's viewport) or in place (tests, wasm).
    pub(crate) fn set_asynchronous_compile(&mut self, asynchronous: bool) {
        self.asynchronous = asynchronous && !cfg!(target_arch = "wasm32");
    }

    pub(super) fn pipelines(&self) -> std::sync::MutexGuard<'_, CompositePipelines> {
        self.pipelines.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Bytes of the last update's working buffer and paint upload buffer.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn update_bytes(&self) -> [u64; 2] {
        self.update_bytes
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests {
    use crate::gpu_composite::*;
    use crate::headless::Headless;
    use texturecraft_core::TextureSet;
    use texturecraft_geom::primitives;

    #[test]
    fn shared_pipelines_release_each_compositors_compile_state() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        if !gpu.shared_test_device {
            return;
        }

        for _ in 0..3 {
            let compiles = Arc::new(crate::PipelineCompiles::default());
            let observer = Arc::downgrade(&compiles);
            let compositor = GpuCompositor::new_with(&gpu.device, true, compiles);

            drop(compositor);

            assert!(observer.upgrade().is_none(), "shared pipelines must not keep a dropped compositor's cache or progress");
        }
    }

    /// Inputs of two texture sets on the GPU, set 0 composited before set 1, under `budget`
    fn two_cached_sets(gpu: &Headless, side: u32, budget: crate::gpu_memory::GpuMemoryBudget) -> GpuCompositor {
        let baked = BakedMaps { resolution: side, maps: BTreeMap::from([(BakedMap::AmbientOcclusion, Arc::new(vec![0.5; (side * side) as usize]))]) };
        let mut project = Project::new("Memory budget", "builtin:plane");
        project.texture_sets.push(TextureSet::new("Plane", 0, side));
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let gbuf = Arc::new(UvGBuffer::new(&mesh, 0, side, side));
        let mut program = CompositeProgram::try_compile_region(&project, &PixelStore::default(), 0, None).unwrap();
        program.set_surface_inputs(&mesh, &gbuf, Some(&baked)).unwrap();
        let mut compositor = GpuCompositor::new(&gpu.device);
        compositor.memory_budget = budget.bytes();
        for ts in [0, 1] {
            compositor.baked_input(&gpu.device, &gpu.queue, ts, program.baked.as_ref()).unwrap();
            if ts == 0 {
                // Set 0 counts as holding more than any fixed automatic budget would allow
                compositor.baked.get_mut(&0).unwrap().bytes = 64 << 30;
            }
            compositor.make_room(ts);
        }
        compositor
    }

    /// A megabyte setting evicts the least recently composited set's inputs once all cached
    /// inputs exceed it, and keeps the inputs of the set just composited
    #[test]
    fn a_chosen_budget_evicts_the_least_recently_used_set() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let compositor = two_cached_sets(&gpu, 256, crate::gpu_memory::GpuMemoryBudget::from_megabytes(1));
        assert!(!compositor.baked.contains_key(&0), "the older set's inputs are evicted");
        assert!(compositor.baked.contains_key(&1), "the set just composited keeps its inputs");
    }

    /// A megabyte setting counts the UV surfaces a set's composites read: an older set's surface
    /// is evicted with its other inputs, the surface of the set just composited stays
    #[test]
    fn a_chosen_budget_counts_and_evicts_uv_surfaces() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let grids = [0, 1].map(|_| Arc::new(UvGBuffer::new(&mesh, 0, 512, 512)));
        let mut compositor = GpuCompositor::new(&gpu.device);
        compositor.memory_budget = crate::gpu_memory::GpuMemoryBudget::from_megabytes(1).bytes();
        for (ts, grid) in grids.iter().enumerate() {
            compositor.uv_surface(&gpu.device, &gpu.queue, &mesh, grid).unwrap();
            compositor.set_grids(ts, [Arc::downgrade(grid)]);
            compositor.make_room(ts);
        }
        let cached = |grid: &Arc<UvGBuffer>| compositor.surfaces.iter().any(|cache| cache.gbuf.ptr_eq(&Arc::downgrade(grid)));
        assert!(!cached(&grids[0]), "the older set's UV surface is evicted");
        assert!(cached(&grids[1]), "the set just composited keeps its UV surface");
    }

    /// A UV grid that is both surface and coverage, and is read by two sets, counts once: a
    /// megabyte setting above its bytes evicts neither set
    #[test]
    fn a_shared_uv_grid_counts_once_against_a_chosen_budget() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let grid = Arc::new(UvGBuffer::new(&mesh, 0, 512, 512));
        let mut compositor = GpuCompositor::new(&gpu.device);
        compositor.uv_surface(&gpu.device, &gpu.queue, &mesh, &grid).unwrap();
        compositor.coverage_buffer(&gpu.device, Some(&grid)).unwrap();
        compositor.set_grids(0, [Arc::downgrade(&grid)]);
        compositor.memory_budget = compositor.grid_bytes() * 3 / 2;
        for ts in [0, 1] {
            compositor.set_grids(ts, [Arc::downgrade(&grid), Arc::downgrade(&grid)]);
            compositor.make_room(ts);
        }
        assert!(compositor.last_use.contains_key(&0) && compositor.last_use.contains_key(&1), "neither set is evicted");
    }

    /// A UV grid a set's composite no longer reads, and no other set does, stays counted: a
    /// chosen budget below its bytes frees it
    #[test]
    fn a_uv_grid_no_set_reads_any_more_stays_counted() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let mesh = Arc::new(primitives::plane(1.0, 1));
        let grid = Arc::new(UvGBuffer::new(&mesh, 0, 256, 256));
        let mut compositor = GpuCompositor::new(&gpu.device);
        compositor.memory_budget = 1;
        compositor.uv_surface(&gpu.device, &gpu.queue, &mesh, &grid).unwrap();
        compositor.set_grids(0, [Arc::downgrade(&grid)]);
        compositor.set_grids(0, []);
        compositor.make_room(0);
        assert!(compositor.surfaces.is_empty(), "the unread UV surface is freed under the budget");
    }

    /// Auto evicts nothing by size: only the GPU's refusal of an allocation frees cached inputs
    #[test]
    fn auto_keeps_cached_inputs_until_the_gpu_refuses() {
        let Some(gpu) = Headless::for_required_tests() else { return };
        let compositor = two_cached_sets(&gpu, 64, crate::gpu_memory::GpuMemoryBudget::default());
        assert!(compositor.baked.contains_key(&0) && compositor.baked.contains_key(&1), "both sets keep their inputs");
    }
}
