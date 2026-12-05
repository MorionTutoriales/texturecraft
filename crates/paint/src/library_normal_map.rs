use rayon::prelude::*;

use crate::normal_map_texel::NormalMapTexel;
use crate::normal_maps::{FLAT, MAX_SIZE};

/// The most samples per pixel side
const MAX_SUPERSAMPLING: usize = 4;

/// One normal map of the library
pub struct LibraryNormalMap {
    pub id: &'static str,
    pub label: &'static str,
    /// Shelf group ("Rounds", "Plates", …)
    pub category: &'static str,
    /// Signed distance to the shape's outline at stamp coordinates (−1..1, y up), negative inside
    pub(crate) outline: fn(f32, f32) -> f32,
    /// Height at stamp coordinates, in stamp units; 0 outside the outline
    pub(crate) height: fn(f32, f32) -> f32,
}

impl LibraryNormalMap {
    /// The map at `size`² pixels (row-major, top row first) with `supersampling`² samples per
    /// pixel. `size` is held within 1..=[`MAX_SIZE`]
    pub fn render(&self, size: usize, supersampling: usize) -> Vec<NormalMapTexel> {
        let size = size.clamp(1, MAX_SIZE);
        let samples = supersampling.clamp(1, MAX_SUPERSAMPLING);

        // Half a pixel in stamp units: the slope is measured across one pixel
        let reach = 1.0 / size as f32;
        let step = 1.0 / (size * samples) as f32;
        let mut pixels = vec![NormalMapTexel { normal: FLAT, coverage: 0.0 }; size * size];
        pixels.par_chunks_mut(size).enumerate().for_each(|(row_index, row)| {
            for (column, pixel) in row.iter_mut().enumerate() {
                let mut sum = [0.0f32; 3];
                let mut covered = 0.0f32;
                for sample in 0..samples * samples {
                    let across = ((column * samples + sample % samples) as f32 + 0.5) * step;
                    let down = ((row_index * samples + sample / samples) as f32 + 0.5) * step;
                    let (x, y) = (across * 2.0 - 1.0, 1.0 - down * 2.0);
                    for (total, part) in sum.iter_mut().zip(self.normal(x, y, reach)) {
                        *total += part;
                    }
                    covered += self.coverage(x, y, reach);
                }
                let coverage = covered / (samples * samples) as f32;
                *pixel = NormalMapTexel { normal: unit(sum), coverage: if coverage.is_finite() { coverage.clamp(0.0, 1.0) } else { 0.0 } };
            }
        });
        pixels
    }

    /// The coverage at stamp coordinates: full out to `reach` past the outline, so every slope is
    /// covered, then fading out across one pixel
    fn coverage(&self, x: f32, y: f32, reach: f32) -> f32 {
        let outline = self.outline;
        ((reach * 3.0 - outline(x, y)) / (reach * 2.0)).clamp(0.0, 1.0)
    }

    /// The normal at stamp coordinates, from the heights `reach` to each side
    fn normal(&self, x: f32, y: f32, reach: f32) -> [f32; 3] {
        let height = self.height;
        let across = (height(x + reach, y) - height(x - reach, y)) / (reach * 2.0);
        let up = (height(x, y + reach) - height(x, y - reach)) / (reach * 2.0);
        unit([-across, -up, 1.0])
    }
}

/// `vector` at length 1; [`FLAT`] for one with no direction
fn unit(vector: [f32; 3]) -> [f32; 3] {
    let length = vector.iter().map(|part| part * part).sum::<f32>().sqrt();
    if length.is_finite() && length > 0.0 { vector.map(|part| part / length) } else { FLAT }
}
