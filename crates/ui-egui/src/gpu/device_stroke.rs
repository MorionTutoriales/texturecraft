use super::{BrushInput, GpuBrushStroke, Renderer, Stamp, TileImage, UvStamp, brush_device, wgpu};
use texturecraft_engine::gpu_failure::GpuFailure;

/// Frees the compositor's cached GPU inputs before a readback's or a smudge append's one retry
/// after running out of GPU memory
pub(super) type ReleaseInputs = std::sync::Arc<dyn Fn() + Send + Sync>;

pub(super) struct DeviceStroke {
    stroke: GpuBrushStroke,
    release: Option<ReleaseInputs>,
}

impl DeviceStroke {
    pub(super) fn start(
        renderer: &mut Renderer,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        surface: brush_device::BrushSurface,
        release: Option<ReleaseInputs>,
    ) -> Result<Box<dyn brush_device::DeviceStroke>, GpuFailure> {
        let begin = |renderer: &mut Renderer, surface: brush_device::BrushSurface| {
            let brush_device::BrushSurface { mesh, bvh, uv, material, depth, settings, alpha_image, stencil, limit, clone, smudge } = surface;
            renderer.start_gpu_brush(device, queue, BrushInput { mesh, bvh, uv, material, depth, settings, alpha_image, stencil, limit, clone, smudge })
        };

        // One more try after freeing the compositor's cached inputs when the GPU ran out of memory
        let stroke = match begin(renderer, surface.clone()) {
            Err(error) if texturecraft_render::gpu_memory::is_out_of_memory(&error) => {
                log::warn!("GPU brush start ran out of memory, freeing cached GPU inputs and retrying: {error}");
                renderer.release_all_composite_inputs();
                begin(renderer, surface)
            }
            result => result,
        };
        match stroke {
            Ok(mut stroke) => {
                if let Some(release) = &release {
                    stroke.set_release_inputs(release.clone());
                }
                Ok(Box::new(Self { stroke, release }))
            }
            Err(error) if texturecraft_render::gpu_memory::is_device_error(&error) => Err(GpuFailure::Device(error)),
            Err(reason) => Err(GpuFailure::Refused(reason)),
        }
    }

    /// `read`, once more after freeing the compositor's cached inputs when the GPU ran out of memory
    fn read<T>(&self, read: impl Fn(&GpuBrushStroke) -> Result<T, String>) -> Result<T, String> {
        match read(&self.stroke) {
            Err(error) if texturecraft_render::gpu_memory::is_out_of_memory(&error) && self.release.is_some() => {
                log::warn!("GPU brush readback ran out of memory, freeing cached GPU inputs and retrying: {error}");
                if let Some(release) = &self.release {
                    release();
                }
                read(&self.stroke)
            }
            result => result,
        }
    }
}

impl brush_device::DeviceStroke for DeviceStroke {
    fn append_world(&mut self, stamps: &[Stamp], use_view: bool) -> Result<brush_device::BrushTiles, String> {
        self.stroke.append_world_with(stamps, use_view)
    }

    fn append_uv(&mut self, stamps: &[UvStamp]) -> Result<brush_device::BrushTiles, String> {
        self.stroke.append_uv(stamps)
    }

    fn read_alpha(&self, tiles: &brush_device::BrushTiles) -> Result<TileImage, String> {
        self.read(|stroke| stroke.read_alpha(tiles))
    }

    fn read_projection(&self, tiles: &brush_device::BrushTiles) -> Result<brush_device::ProjectedTiles, String> {
        self.read(|stroke| stroke.read_projection(tiles))
    }

    fn read_carried(
        &self,
        tiles: &brush_device::BrushTiles,
    ) -> Result<(TileImage, std::collections::BTreeMap<texturecraft_engine::core::Channel, TileImage>), String> {
        self.read(|stroke| stroke.read_carried(tiles))
    }

    fn read_channel_alphas(
        &self,
        tiles: &brush_device::BrushTiles,
    ) -> Result<std::collections::BTreeMap<texturecraft_engine::core::Channel, TileImage>, String> {
        self.read(|stroke| stroke.read_channel_alphas(tiles))
    }

    fn read_smudge_lanes(&self, tiles: &brush_device::BrushTiles) -> Result<Vec<texturecraft_engine::paint::SmudgeLane>, String> {
        self.read(|stroke| stroke.read_smudge_lanes(tiles))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        &self.stroke
    }
}
