use super::{IntoParallelRefIterator, ParallelIterator};

#[derive(Clone, Copy)]
pub(super) enum RgbaEncoding {
    Bytes = 1,
    Shorts = 2,
    Floats = 4,
}

impl RgbaEncoding {
    pub(super) fn for_texels(rgba: &[[f32; 4]]) -> Self {
        let exact = |v: f32, scale: f32| {
            let integer = (v * scale).round();
            integer >= 0.0 && integer <= scale && (v == integer / scale || v == integer * (1.0 / scale))
        };
        if rgba.par_iter().all(|pixel| pixel.iter().all(|&v| exact(v, 255.0))) {
            Self::Bytes
        } else if rgba.par_iter().all(|pixel| pixel.iter().all(|&v| exact(v, 65535.0))) {
            Self::Shorts
        } else {
            Self::Floats
        }
    }

    pub(super) fn word(self, [r, g, b, a]: [f32; 4], lane: usize) -> u32 {
        match self {
            Self::Bytes => {
                let byte = |v: f32| (v * 255.0).round() as u8;
                u32::from_le_bytes([byte(r), byte(g), byte(b), byte(a)])
            }
            Self::Shorts => {
                let short = |v: f32| (v * 65535.0).round() as u32;
                let [low, high] = if lane == 0 { [r, g] } else { [b, a] };
                short(low) | (short(high) << 16)
            }
            Self::Floats => [r, g, b, a][lane].to_bits(),
        }
    }
}
