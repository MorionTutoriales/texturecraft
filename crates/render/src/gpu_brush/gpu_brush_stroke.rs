use super::{
    Arc, BTreeMap, BrushInput, CHUNK, Dab, DeviceExt, GpuStencil, PROJECTION_READBACK_TILES, PROJECTION_TILE_BYTES, Parameters, ProjectedTiles, ROW_BYTES,
    SpareAlpha, Stamp, TILE, TILE_BYTES, TileDabs, TileImage, Tiles, UvStamp, Vec2, Visibility, buffer, buffer_copy, covered_tiles, extent, footprint, storage,
    tile_copy,
};

pub struct GpuBrushStroke {
    pub(super) input: BrushInput,
    pub(super) pipeline: wgpu::ComputePipeline,
    pub(super) device: wgpu::Device,
    pub(super) queue: wgpu::Queue,
    pub(super) surface: (wgpu::TextureView, wgpu::Buffer),
    pub(super) visibility: Visibility,
    pub(super) alpha: wgpu::Texture,
    pub(super) view: wgpu::TextureView,
    pub(super) tip: wgpu::TextureView,
    pub(super) params: Parameters,
    pub(super) scratch: Option<wgpu::Buffer>,
    pub(super) projection: Option<(GpuStencil, wgpu::ComputePipeline)>,
    /// The alpha tiles the stroke wrote, cleared when the next stroke reuses its map
    pub(super) written: Tiles,
    pub(super) spare_alpha: SpareAlpha,
}

impl Drop for GpuBrushStroke {
    fn drop(&mut self) {
        if let Ok(mut spare) = self.spare_alpha.lock() {
            *spare = Some((self.alpha.clone(), std::mem::take(&mut self.written)));
        }
    }
}

impl GpuBrushStroke {
    pub fn view(&self) -> wgpu::TextureView {
        self.view.clone()
    }

    pub fn stencil(&self) -> Option<GpuStencil> {
        self.projection.as_ref().map(|(stencil, _)| stencil.clone())
    }

    pub fn append_world(&mut self, stamps: &[Stamp]) -> Result<Tiles, String> {
        let mut bins = TileDabs::new();
        let input = &self.input;
        let size = Vec2::new(input.uv.width as f32, input.uv.height as f32);
        let mut dabs = Vec::new();
        for stamp in stamps {
            if !stamp.radius.is_finite() || stamp.radius <= 0.0 || !stamp.center.is_finite() {
                continue;
            }

            let (source, to_source) = match stamp.source {
                Some(source) => (source.origin.extend(1.0).to_array(), source.to_source.to_cols_array_2d().map(|[x, y, z]| [x, y, z, 0.0])),
                None => ([0.0; 4], [[0.0; 4]; 3]),
            };
            let index = dabs.len() as u32;
            dabs.push(Dab {
                center: stamp.center.extend(stamp.radius).to_array(),
                normal: stamp.normal.extend(stamp.depth).to_array(),
                tangent: stamp.tangent.extend(stamp.flow).to_array(),
                bitangent: stamp.bitangent.extend(stamp.hardness).to_array(),
                seed: stamp.seed,
                padding: [0; 3],
                source,
                to_source,
            });
            let extent = stamp.world_extent();
            let mut touched = Tiles::new();
            input.bvh.query_box(stamp.center - extent, stamp.center + extent, |triangle| {
                if input.mesh.material_of(triangle as usize) == Some(input.material)
                    && let Some((lo, hi)) = footprint(&input.mesh, triangle, stamp)
                {
                    touched.extend(covered_tiles(lo * size, hi * size, size));
                }
            });
            for tile in touched {
                bins.entry(tile).or_default().push(index);
            }
        }
        self.dispatch(&bins, &dabs, false)?;
        Ok(bins.into_keys().collect())
    }

    pub fn append_uv(&mut self, stamps: &[UvStamp]) -> Result<Tiles, String> {
        let mut bins = TileDabs::new();
        let size = Vec2::new(self.input.uv.width as f32, self.input.uv.height as f32);
        let mut dabs = Vec::new();
        for stamp in stamps {
            if !stamp.radius.is_finite() || stamp.radius <= 0.0 || !stamp.center.is_finite() {
                continue;
            }

            let center = stamp.center * size;
            let radius = stamp.radius * size.x;
            let (sin, cos) = stamp.angle.to_radians().sin_cos();
            let index = dabs.len() as u32;
            dabs.push(Dab {
                center: [center.x, center.y, 0.0, radius],
                normal: [0.0; 4],
                tangent: [cos, sin, 0.0, stamp.flow],
                bitangent: [0.0, 0.0, 0.0, stamp.hardness],
                seed: stamp.seed,
                padding: [0; 3],
                source: [0.0; 4],
                to_source: [[0.0; 4]; 3],
            });
            let reach = Vec2::splat(radius * Stamp::PLANAR_RADIUS_SCALE);
            for tile in covered_tiles(center - reach, center + reach, size) {
                bins.entry(tile).or_default().push(index);
            }
        }
        self.dispatch(&bins, &dabs, true)?;
        Ok(bins.into_keys().collect())
    }

    pub(super) fn dispatch(&mut self, tiles: &TileDabs, dabs: &[Dab], uv: bool) -> Result<(), String> {
        if tiles.is_empty() || dabs.is_empty() {
            return Ok(());
        }

        let mut params = self.params;
        params.flags[0] = u32::from(uv);
        self.written.extend(tiles.keys());
        let coordinates: Vec<_> = tiles.iter().collect();
        let (device, queue) = (&self.device, &self.queue);
        crate::gpu_trace::scoped(device, "GPU brush dispatch", || {
            let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("tc_brush_parameters"),
                contents: bytemuck::bytes_of(&params),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let dabs = storage(device, "tc_brush_dabs", dabs);
            let bytes = coordinates.len().min(CHUNK) as u64 * TILE_BYTES;
            if self.scratch.as_ref().is_none_or(|buffer| buffer.size() < bytes) {
                self.scratch = Some(buffer(device, "tc_brush_scratch", bytes.next_power_of_two(), wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC));
            }
            let scratch = self.scratch.as_ref().ok_or("brush scratch buffer missing")?;
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_brush") });
            for chunk in coordinates.chunks(CHUNK) {
                // Origins, dab offsets/counts and optional quick-mask offsets
                let mut cells = vec![0; chunk.len() * 5];
                for (tile, (&(x, y), indices)) in chunk.iter().copied().enumerate() {
                    let first = cells.len() as u32;
                    cells.extend(indices);
                    let mask = self.input.limit.as_ref().and_then(|(mask, _)| mask.tile(x, y));
                    let limit = mask.map_or(0, |mask| {
                        let offset = cells.len() as u32;
                        cells.extend(mask.as_chunks::<2>().0.iter().map(|&[lo, hi]| u32::from(lo) | (u32::from(hi) << 16)));
                        offset
                    });
                    cells[tile * 5..tile * 5 + 5].copy_from_slice(&[x * TILE, y * TILE, first, indices.len() as u32, limit]);
                }
                let cells = storage(device, "tc_brush_tiles", &cells);
                let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("tc_brush_inputs"),
                    layout: &self.pipeline.get_bind_group_layout(0),
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 1, resource: self.visibility.nodes.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 2, resource: self.visibility.triangles.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&self.surface.0) },
                        wgpu::BindGroupEntry { binding: 4, resource: self.surface.1.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&self.view) },
                        wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&self.visibility.depth) },
                        wgpu::BindGroupEntry { binding: 7, resource: dabs.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 8, resource: cells.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 9, resource: scratch.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 10, resource: wgpu::BindingResource::TextureView(&self.tip) },
                    ],
                });
                {
                    let mut pass = encoder.begin_compute_pass(&Default::default());
                    pass.set_pipeline(&self.pipeline);
                    pass.set_bind_group(0, &bind, &[]);
                    pass.dispatch_workgroups(TILE / 16, TILE / 8, chunk.len() as u32);
                }
                for (i, (&(x, y), _)) in chunk.iter().copied().enumerate() {
                    encoder.copy_buffer_to_texture(buffer_copy(scratch, i), tile_copy(&self.alpha, x * TILE, y * TILE), extent(TILE, TILE));
                }
            }
            queue.submit([encoder.finish()]);
            Ok::<_, String>(())
        })?
    }

    pub(super) fn validate_readback_tiles(&self, tiles: &Tiles) -> Result<(), String> {
        let width = self.input.uv.width / TILE;
        let height = self.input.uv.height / TILE;
        if tiles.iter().any(|&(x, y)| x >= width || y >= height) {
            return Err("A GPU brush readback tile is outside the texture set.".into());
        }

        Ok(())
    }

    pub fn read_alpha(&self, tiles: &Tiles) -> Result<TileImage, String> {
        self.validate_readback_tiles(tiles)?;
        let mut alpha = TileImage::new(self.input.uv.width, self.input.uv.height, 1);
        if tiles.is_empty() {
            return Ok(alpha);
        }

        let (device, queue) = (&self.device, &self.queue);
        let read = crate::gpu_trace::scoped(device, "GPU brush readback buffer", || {
            buffer(device, "tc_brush_read_alpha", tiles.len().min(CHUNK) as u64 * TILE_BYTES, wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ)
        })?;
        let coords: Vec<_> = tiles.iter().copied().collect();
        for chunk in coords.chunks(CHUNK) {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_brush_read_alpha") });
            for (i, &(x, y)) in chunk.iter().enumerate() {
                encoder.copy_texture_to_buffer(tile_copy(&self.alpha, x * TILE, y * TILE), buffer_copy(&read, i), extent(TILE, TILE));
            }
            let index = queue.submit([encoder.finish()]);
            let slice = read.slice(..chunk.len() as u64 * TILE_BYTES);
            let (send, receive) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |result| {
                let _ = send.send(result);
            });
            device.poll(wgpu::PollType::Wait { submission_index: Some(index), timeout: None }).map_err(|e| e.to_string())?;
            receive.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
            {
                let mapped = slice.get_mapped_range().map_err(|e| e.to_string())?;
                for (bytes, &(x, y)) in mapped.as_chunks::<{ TILE_BYTES as usize }>().0.iter().zip(chunk) {
                    let samples: Vec<_> = bytes
                        .as_chunks::<{ ROW_BYTES as usize }>()
                        .0
                        .iter()
                        .flat_map(|row| row[..(TILE * 2) as usize].as_chunks::<2>().0.iter().map(|&value| u16::from_le_bytes(value)))
                        .collect();
                    if samples.iter().any(|&a| a != 0) {
                        alpha.set_tile(x, y, Some(Arc::new(samples)));
                    }
                }
            }
            read.unmap();
        }
        Ok(alpha)
    }
    /// Read the projected linear RGB and image alpha of the touched tiles.
    /// The stroke's geometric coverage remains in the separate alpha map.
    pub fn read_projection(&self, tiles: &Tiles) -> Result<ProjectedTiles, String> {
        let Some((stencil, pipeline)) = &self.projection else { return Err("The stroke has no GPU projection.".into()) };
        if tiles.is_empty() {
            return Ok(BTreeMap::new());
        }

        let (device, queue) = (&self.device, &self.queue);
        let limits = device.limits();
        let tiles_per_batch = PROJECTION_READBACK_TILES
            .min((limits.max_storage_buffer_binding_size.min(limits.max_buffer_size) / PROJECTION_TILE_BYTES) as usize)
            .min(limits.max_compute_workgroups_per_dimension as usize);
        if tiles_per_batch == 0 {
            return Err("The GPU projection readback exceeds the adapter's buffer limits.".into());
        }

        self.validate_readback_tiles(tiles)?;
        let coords: Vec<_> = tiles.iter().copied().collect();
        let bytes = tiles.len().min(tiles_per_batch) as u64 * PROJECTION_TILE_BYTES;
        let (output, read) = crate::gpu_trace::scoped(device, "GPU projection readback buffers", || {
            (
                buffer(device, "tc_projected_tiles", bytes, wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC),
                buffer(device, "tc_read_projected_tiles", bytes, wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ),
            )
        })?;
        let layout = pipeline.get_bind_group_layout(0);
        let mut samples = BTreeMap::new();
        for chunk in coords.chunks(tiles_per_batch) {
            let bytes = chunk.len() as u64 * PROJECTION_TILE_BYTES;
            let origins: Vec<_> = chunk.iter().map(|&(x, y)| [x * TILE, y * TILE]).collect();
            let submitted = crate::gpu_trace::scoped(device, "GPU projection readback", || {
                let tile_origins = storage(device, "tc_projected_tile_origins", &origins);
                let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("tc_projected_tiles"),
                    layout: &layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&self.view) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&self.surface.0) },
                        wgpu::BindGroupEntry { binding: 2, resource: self.surface.1.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&stencil.image) },
                        wgpu::BindGroupEntry { binding: 4, resource: stencil.uniforms.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 5, resource: tile_origins.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 6, resource: output.as_entire_binding() },
                    ],
                });
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("tc_read_projected_tiles") });
                {
                    let mut pass = encoder.begin_compute_pass(&Default::default());
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &bindings, &[]);
                    pass.dispatch_workgroups(TILE / 8, TILE / 8, chunk.len() as u32);
                }
                encoder.copy_buffer_to_buffer(&output, 0, &read, 0, Some(bytes));
                queue.submit([encoder.finish()])
            })?;
            let slice = read.slice(..bytes);
            let (sender, receiver) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
            device.poll(wgpu::PollType::Wait { submission_index: Some(submitted), timeout: None }).map_err(|e| e.to_string())?;
            receiver.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
            {
                let mapping = slice.get_mapped_range().map_err(|e| e.to_string())?;
                let rgba: &[[f32; 4]] = bytemuck::try_cast_slice(&mapping).map_err(|e| e.to_string())?;
                for (&tile, texels) in chunk.iter().zip(rgba.as_chunks::<{ texturecraft_texel::TILE_AREA }>().0) {
                    samples.insert(tile, texels.to_vec());
                }
            }
            read.unmap();
        }
        Ok(samples)
    }
}
