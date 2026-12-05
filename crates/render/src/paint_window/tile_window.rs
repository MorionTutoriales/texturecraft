use super::{TILE, TILE_AREA, TileImage};

#[derive(Clone, Copy)]
pub(crate) struct TileWindow {
    pub origin: [u32; 2],
    pub size: [u32; 2],
}

impl TileWindow {
    pub fn covering(min: [u32; 2], max: [u32; 2], image_size: [u32; 2]) -> Self {
        let origin = min.map(|p| p / TILE);
        let end = [max[0].min(image_size[0]).div_ceil(TILE), max[1].min(image_size[1]).div_ceil(TILE)];
        Self { origin, size: [end[0].saturating_sub(origin[0]), end[1].saturating_sub(origin[1])] }
    }

    pub fn words(self, images: &[TileImage], limit: usize) -> Option<usize> {
        let mut words = images.len().max(1);
        for image in images {
            words = self.image_words(image, words, limit)?;
        }
        (words <= limit).then_some(words)
    }

    pub(super) fn image_words(self, image: &TileImage, mut words: usize, limit: usize) -> Option<usize> {
        words += (self.size[0] * self.size[1]) as usize;
        let per_tile = TILE_AREA * image.comps() / 2;
        for y in self.origin[1]..self.origin[1] + self.size[1] {
            let allocated = (self.origin[0]..self.origin[0] + self.size[0]).filter(|&x| image.is_allocated(x, y)).count();
            words += allocated * per_tile;
            if words > limit {
                return None;
            }
        }
        (words <= limit).then_some(words)
    }

    /// An offset per image, followed by each image's tile table and packed tile data.
    pub fn pack(self, images: &[TileImage], words: usize, output: &mut Vec<u32>) {
        output.clear();
        output.reserve(words);
        output.resize(images.len().max(1), 0);
        for (i, image) in images.iter().enumerate() {
            output[i] = output.len() as u32;
            self.pack_image(image, output);
        }
    }

    pub(super) fn pack_image(self, image: &TileImage, output: &mut Vec<u32>) {
        let table = output.len();
        output.resize(table + (self.size[0] * self.size[1]) as usize, 0);
        for y in 0..self.size[1] {
            for x in 0..self.size[0] {
                let Some(tile) = image.tile(x + self.origin[0], y + self.origin[1]) else { continue };
                output[table + (y * self.size[0] + x) as usize] = output.len() as u32;
                #[cfg(target_endian = "little")]
                if let Ok(words) = bytemuck::try_cast_slice::<u16, u32>(tile) {
                    output.extend_from_slice(words);
                    continue;
                }

                output.extend(tile.as_chunks::<2>().0.iter().map(|&[lo, hi]| u32::from(lo) | (u32::from(hi) << 16)));
            }
        }
    }

    /// The words of [`Self::pack_sampled`]: only the texels a composite reading every
    /// `step`-th texel samples (`stored_sample` with the sampled flag)
    pub fn sampled_words(self, images: &[TileImage], step: u32, limit: usize) -> Option<usize> {
        let (texels, tile_step) = sampled_layout(step);
        let mut words = images.len().max(1);
        for image in images {
            words += (self.size[0] * self.size[1]) as usize;
            let per_tile = texels * image.comps() / 2;
            for y in self.read_tiles(1, tile_step) {
                let allocated = self.read_tiles(0, tile_step).filter(|&x| image.is_allocated(x, y)).count();
                words += allocated * per_tile;
                if words > limit {
                    return None;
                }
            }
        }
        (words <= limit).then_some(words)
    }

    /// [`Self::pack`] holding only the texels at multiples of `step` (a power of two): per tile
    /// the sampled texels row-major, and only the tiles holding one
    pub fn pack_sampled(self, images: &[TileImage], step: u32, words: usize, output: &mut Vec<u32>) {
        let (_, tile_step) = sampled_layout(step);
        let sub = step.min(TILE) as usize;
        output.clear();
        output.reserve(words);
        output.resize(images.len().max(1), 0);
        for (i, image) in images.iter().enumerate() {
            output[i] = output.len() as u32;
            let table = output.len();
            let comps = image.comps();
            output.resize(table + (self.size[0] * self.size[1]) as usize, 0);
            for y in self.read_tiles(1, tile_step) {
                for x in self.read_tiles(0, tile_step) {
                    let Some(tile) = image.tile(x, y) else { continue };
                    output[table + ((y - self.origin[1]) * self.size[0] + x - self.origin[0]) as usize] = output.len() as u32;
                    for row in (0..TILE as usize).step_by(sub) {
                        for column in (0..TILE as usize).step_by(sub) {
                            let at = (row * TILE as usize + column) * comps;
                            output.extend(tile[at..at + comps].as_chunks::<2>().0.iter().map(|&[lo, hi]| u32::from(lo) | (u32::from(hi) << 16)));
                        }
                    }
                }
            }
        }
    }

    /// The window's tiles along `axis` that hold a sampled texel: every `tile_step`-th atlas tile
    fn read_tiles(self, axis: usize, tile_step: u32) -> impl Iterator<Item = u32> {
        let (start, end) = (self.origin[axis], self.origin[axis] + self.size[axis]);
        (start.next_multiple_of(tile_step)..end).step_by(tile_step as usize)
    }
}

/// The sampled texels per tile and the atlas tile step for a composite reading every `step`-th
/// texel (a power of two)
fn sampled_layout(step: u32) -> (usize, u32) {
    let sub = step.clamp(1, TILE);
    (((TILE / sub) * (TILE / sub)) as usize, (step / TILE).max(1))
}
