//! Compose the Quick Mask overlay from the viewport's current material and brush coverage.

use std::collections::BTreeMap;
use texturecraft_texel::{TILE, TileImage};
use wgpu::util::DeviceExt;

mod quick_mask_alpha;
mod quick_mask_gpu;
mod quick_mask_overlay;

pub use quick_mask_alpha::QuickMaskAlpha;
pub(crate) use quick_mask_gpu::QuickMaskGpu;
pub use quick_mask_overlay::QuickMaskOverlay;

fn coverage_texture(device: &wgpu::Device, size: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("tc_quick_mask_coverage"),
        size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R16Uint,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn upload_coverage(device: &wgpu::Device, queue: &wgpu::Queue, size: u32, mask: &TileImage) -> wgpu::TextureView {
    let texture = coverage_texture(device, size);
    let (width, height) = (mask.width(), mask.height());
    let mut coverage = vec![0u16; (size * size) as usize];
    for (tx, ty) in mask.allocated() {
        let Some(tile) = mask.tile(tx, ty) else { continue };

        // Only visit samples in allocated tiles. Their source position matches the CPU overlay
        let first_x = (tx * TILE * size).div_ceil(width);
        let last_x = (((tx + 1) * TILE).min(width) * size).div_ceil(width);
        let first_y = (ty * TILE * size).div_ceil(height);
        let last_y = (((ty + 1) * TILE).min(height) * size).div_ceil(height);
        for y in first_y..last_y {
            let row = y * height / size % TILE;
            for x in first_x..last_x {
                let column = x * width / size % TILE;
                coverage[(y * size + x) as usize] = tile[(row * TILE + column) as usize];
            }
        }
    }
    queue.write_texture(
        texture.as_image_copy(),
        bytemuck::cast_slice(&coverage),
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size * 2), rows_per_image: None },
        wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
    );
    texture.create_view(&Default::default())
}
