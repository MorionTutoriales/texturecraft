//! The built-in normal map library: hard surface details generated in code (no image files). Each
//! map is a height shape over the stamp square, and its normals are the slopes of that height, so
//! it is exact at any resolution. A map covers its shape alone, so laid over another normal map it
//! changes nothing around the shape.

use rayon::prelude::*;

use crate::alphas::{len, ngon, seg};
use crate::brush::smoothstep;

/// The largest size in pixels a map renders at
pub const MAX_SIZE: usize = 4096;

/// The most samples per pixel side
const MAX_SUPERSAMPLING: usize = 4;

/// The normal of a flat surface
pub const FLAT: [f32; 3] = [0.0, 0.0, 1.0];

/// How high a raised shape stands, in stamp units (the stamp spans −1..1)
const DEPTH: f32 = 0.12;

/// Width of a shape's sloping edge in stamp units
const BEVEL: f32 = 0.16;

const ROUND: &str = "Rounds";
const PLATE: &str = "Plates";
const FASTENER: &str = "Fasteners";

/// One pixel of a rendered map
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NormalMapTexel {
    /// Unit tangent-space normal, OpenGL (+Y up the image)
    pub normal: [f32; 3],
    /// How much of the pixel the shape covers, 0..1: the map's opacity there
    pub coverage: f32,
}

/// One normal map of the library
pub struct LibraryNormalMap {
    pub id: &'static str,
    pub label: &'static str,
    /// Shelf group ("Rounds", "Plates", …)
    pub category: &'static str,
    /// Signed distance to the shape's outline at stamp coordinates (−1..1, y up), negative inside
    outline: fn(f32, f32) -> f32,
    /// Height at stamp coordinates, in stamp units; 0 outside the outline
    height: fn(f32, f32) -> f32,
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

const LIBRARY: [LibraryNormalMap; 10] = [
    entry("dome", "Dome", ROUND, dome_outline, dome),
    entry("button_round", "Round button", ROUND, button_round_outline, button_round),
    entry("button_recessed", "Recessed button", ROUND, button_recessed_outline, button_recessed),
    entry("recess_round", "Round recess", ROUND, button_round_outline, recess_round),
    entry("square_beveled", "Beveled square", PLATE, square_outline, square_beveled),
    entry("rectangle_beveled", "Beveled rectangle", PLATE, rectangle_outline, rectangle_beveled),
    entry("capsule", "Capsule", PLATE, capsule_outline, capsule),
    entry("hexagon_beveled", "Beveled hexagon", PLATE, hexagon_outline, hexagon_beveled),
    entry("cross_beveled", "Beveled cross", PLATE, cross_outline, cross_beveled),
    entry("rivet_washer", "Washer rivet", FASTENER, button_recessed_outline, rivet_washer),
];

const fn entry(id: &'static str, label: &'static str, category: &'static str, outline: fn(f32, f32) -> f32, height: fn(f32, f32) -> f32) -> LibraryNormalMap {
    LibraryNormalMap { id, label, category, outline, height }
}

/// Every library normal map, in shelf order
pub fn library() -> &'static [LibraryNormalMap] {
    &LIBRARY
}

/// A library normal map by id or label (case, spaces, `_` and `-` ignored)
pub fn find(name: &str) -> Option<&'static LibraryNormalMap> {
    let plain = |text: &str| text.to_ascii_lowercase().replace([' ', '_', '-'], "");
    let wanted = plain(name);
    library().iter().find(|map| plain(map.id) == wanted || plain(map.label) == wanted)
}

// ---------------------------------------------------------------------------------------------
// Profiles

/// A flat-topped shape from its signed distance (negative inside): the height climbs over `bevel`
/// from the edge inward
fn raised(distance: f32, bevel: f32) -> f32 {
    smoothstep(0.0, bevel, -distance)
}

/// A rounded cap of `radius`, meeting the flat around it without a crease
fn cap(distance_to_center: f32, radius: f32) -> f32 {
    let across = (distance_to_center / radius).min(1.0);
    let rest = 1.0 - across * across;
    rest * rest
}

/// Signed distance to a box of half sizes `half` whose corners are rounded by `corner`
fn rounded_box(x: f32, y: f32, half: [f32; 2], corner: f32) -> f32 {
    let (beyond_x, beyond_y) = (x.abs() - half[0] + corner, y.abs() - half[1] + corner);
    len(beyond_x.max(0.0), beyond_y.max(0.0)) + beyond_x.max(beyond_y).min(0.0) - corner
}

// ---------------------------------------------------------------------------------------------
// Outlines

fn dome_outline(x: f32, y: f32) -> f32 {
    len(x, y) - 0.85
}

fn button_round_outline(x: f32, y: f32) -> f32 {
    len(x, y) - 0.8
}

fn button_recessed_outline(x: f32, y: f32) -> f32 {
    len(x, y) - 0.85
}

fn square_outline(x: f32, y: f32) -> f32 {
    rounded_box(x, y, [0.8, 0.8], 0.18)
}

fn rectangle_outline(x: f32, y: f32) -> f32 {
    rounded_box(x, y, [0.88, 0.46], 0.12)
}

fn capsule_outline(x: f32, y: f32) -> f32 {
    let (distance, _) = seg(x, y, [-0.55, 0.0], [0.55, 0.0]);
    distance - 0.34
}

fn hexagon_outline(x: f32, y: f32) -> f32 {
    ngon(x, y, 6, 0.76, 0.0)
}

fn cross_outline(x: f32, y: f32) -> f32 {
    let bar = |along: f32, across: f32| rounded_box(along, across, [0.85, 0.26], 0.08);
    bar(x, y).min(bar(y, x))
}

// ---------------------------------------------------------------------------------------------
// Heights

fn dome(x: f32, y: f32) -> f32 {
    DEPTH * 3.0 * cap(len(x, y), 0.85)
}

fn button_round(x: f32, y: f32) -> f32 {
    DEPTH * raised(button_round_outline(x, y), BEVEL)
}

fn button_recessed(x: f32, y: f32) -> f32 {
    DEPTH * (raised(button_recessed_outline(x, y), BEVEL) - 0.7 * raised(len(x, y) - 0.55, BEVEL))
}

fn recess_round(x: f32, y: f32) -> f32 {
    -button_round(x, y)
}

fn square_beveled(x: f32, y: f32) -> f32 {
    DEPTH * raised(square_outline(x, y), BEVEL)
}

fn rectangle_beveled(x: f32, y: f32) -> f32 {
    DEPTH * raised(rectangle_outline(x, y), BEVEL)
}

fn capsule(x: f32, y: f32) -> f32 {
    DEPTH * raised(capsule_outline(x, y), BEVEL * 1.5)
}

fn hexagon_beveled(x: f32, y: f32) -> f32 {
    DEPTH * raised(hexagon_outline(x, y), BEVEL)
}

fn cross_beveled(x: f32, y: f32) -> f32 {
    DEPTH * raised(cross_outline(x, y), BEVEL)
}

fn rivet_washer(x: f32, y: f32) -> f32 {
    DEPTH * (0.45 * raised(button_recessed_outline(x, y), BEVEL * 0.6) + 2.0 * cap(len(x, y), 0.55))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: usize = 128;

    fn at(pixels: &[NormalMapTexel], column: usize, row: usize) -> [f32; 3] {
        pixels[row * SIZE + column].normal
    }

    #[test]
    fn every_normal_map_is_unit_length_flat_at_its_border_and_deterministic() {
        let mut ids = std::collections::BTreeSet::new();
        for map in library() {
            assert!(ids.insert(map.id), "duplicate {}", map.id);
            assert_eq!(find(map.label).map(|found| found.id), Some(map.id));

            let pixels = map.render(SIZE, 2);
            assert_eq!(pixels.len(), SIZE * SIZE);
            for NormalMapTexel { normal, coverage } in &pixels {
                assert!((0.0..=1.0).contains(coverage), "{}: {coverage}", map.id);
                let length = normal.iter().map(|part| part * part).sum::<f32>().sqrt();
                assert!((length - 1.0).abs() < 1e-4 && normal[2] > 0.0, "{}: {normal:?}", map.id);
            }
            for edge in 0..SIZE {
                for (column, row) in [(edge, 0), (edge, SIZE - 1), (0, edge), (SIZE - 1, edge)] {
                    assert_eq!(at(&pixels, column, row), FLAT, "{}: the surface around the shape stays flat", map.id);
                }
            }
            assert!(pixels.iter().any(|texel| texel.normal[2] < 0.95), "{} has no relief", map.id);
            assert_eq!(pixels, map.render(SIZE, 2), "{} is not deterministic", map.id);
        }
        assert!(find("ROUND button").is_some() && find("nope").is_none());
    }

    #[test]
    fn every_shape_is_symmetric_left_to_right_and_top_to_bottom() {
        for map in library() {
            let pixels = map.render(SIZE, 1);
            for row in 0..SIZE {
                for column in 0..SIZE {
                    let here = at(&pixels, column, row);
                    let mirrored = at(&pixels, SIZE - 1 - column, row);
                    let flipped = at(&pixels, column, SIZE - 1 - row);
                    let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);
                    assert!(close(here, [-mirrored[0], mirrored[1], mirrored[2]]), "{} at {column},{row}", map.id);
                    assert!(close(here, [flipped[0], -flipped[1], flipped[2]]), "{} at {column},{row}", map.id);

                    let coverage = |column: usize, row: usize| pixels[row * SIZE + column].coverage;
                    assert!((coverage(column, row) - coverage(SIZE - 1 - column, row)).abs() < 1e-3, "{} at {column},{row}", map.id);
                    assert!((coverage(column, row) - coverage(column, SIZE - 1 - row)).abs() < 1e-3, "{} at {column},{row}", map.id);
                }
            }
        }
    }

    /// OpenGL normals: a raised shape faces away from its center, +X right and +Y up the image
    #[test]
    fn a_raised_shape_faces_outward_and_a_recess_inward() {
        let (middle, near, far) = (SIZE / 2, SIZE / 5, SIZE - 1 - SIZE / 5);
        let dome = find("dome").unwrap().render(SIZE, 2);
        assert!(at(&dome, near, middle)[0] < -0.1, "left side faces left");
        assert!(at(&dome, far, middle)[0] > 0.1, "right side faces right");
        assert!(at(&dome, middle, near)[1] > 0.1, "top side faces up");
        assert!(at(&dome, middle, far)[1] < -0.1, "bottom side faces down");

        let bevel = SIZE / 6;
        let button = find("button_round").unwrap().render(SIZE, 2);
        let recess = find("recess_round").unwrap().render(SIZE, 2);
        assert!(at(&button, bevel, middle)[0] < -0.1);
        assert!(at(&recess, bevel, middle)[0] > 0.1);
        assert_eq!(at(&button, middle, middle), FLAT, "a button's top is flat");
    }

    #[test]
    fn the_shape_keeps_its_slopes_at_any_resolution() {
        for map in library() {
            let mean_tilt = |size: usize| map.render(size, 2).iter().map(|texel| 1.0 - texel.normal[2]).sum::<f32>() / (size * size) as f32;
            let (coarse, fine) = (mean_tilt(128), mean_tilt(512));
            assert!((coarse - fine).abs() < fine * 0.08, "{}: {coarse} at 128, {fine} at 512", map.id);
        }
    }

    #[test]
    fn a_map_covers_its_shape_and_nothing_around_it() {
        for map in library() {
            let pixels = map.render(SIZE, 2);
            let coverage = |column: usize, row: usize| pixels[row * SIZE + column].coverage;
            for edge in 0..SIZE {
                for (column, row) in [(edge, 0), (edge, SIZE - 1), (0, edge), (SIZE - 1, edge)] {
                    assert_eq!(coverage(column, row), 0.0, "{}: the surface around the shape is left alone", map.id);
                }
            }
            assert_eq!(coverage(SIZE / 2, SIZE / 2), 1.0, "{}: flat insides are covered too", map.id);
            assert!(pixels.iter().any(|texel| texel.coverage > 0.0 && texel.coverage < 1.0), "{}: a smooth edge", map.id);
            for texel in pixels.iter().filter(|texel| texel.normal[2] < 0.99) {
                assert!(texel.coverage > 0.9, "{}: a slope outside the coverage, {texel:?}", map.id);
            }
        }
    }

    #[test]
    fn hostile_sizes_stay_within_bounds() {
        let map = &library()[0];
        assert_eq!(map.render(0, 0).len(), 1);
        assert_eq!(map.render(3, usize::MAX).len(), 9);
    }
}
