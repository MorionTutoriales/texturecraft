//! A library normal map rendered as the image resource it becomes. Rendering and encoding one is slow enough to notice on
//! every placement, so each map's picture is made once and shared by every project

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use texturecraft_paint::normal_maps::LibraryNormalMap;

use crate::{EngineError, Result, Session};

/// Resource names of library normal maps start with this
const PREFIX: &str = "normalmap_";
/// Resource names of library normal maps end with this: they are stored as PNG
const EXTENSION: &str = ".png";
/// Pixels per side a map is added at
const SIZE_PX: u32 = 512;
/// Samples per pixel side when a map is rendered, for smooth edges
const SUPERSAMPLING: usize = 2;

type Encoded = HashMap<&'static str, Arc<Vec<u8>>>;

/// The PNG of each map made so far, by id: at most one per library map
static ENCODED: LazyLock<Mutex<Encoded>> = LazyLock::new(Mutex::default);

pub(crate) struct NormalMapPicture {
    file_name: String,
    png: Arc<Vec<u8>>,
}

impl NormalMapPicture {
    pub(crate) fn of(map: &LibraryNormalMap) -> Result<NormalMapPicture> {
        let file_name = format!("{PREFIX}{}{EXTENSION}", map.id);
        let cached = ENCODED.lock().unwrap_or_else(PoisonError::into_inner).get(map.id).cloned();
        if let Some(png) = cached {
            return Ok(NormalMapPicture { file_name, png });
        }

        // Not rendered under the lock: two first uses at once would only render the same bytes twice
        let png = Arc::new(encode(map)?);
        let png = ENCODED.lock().unwrap_or_else(PoisonError::into_inner).entry(map.id).or_insert(png).clone();
        Ok(NormalMapPicture { file_name, png })
    }

    /// The resource of `session` holding exactly this picture; an image of the user's with the same name does not count
    pub(crate) fn held_by(&self, session: &Session) -> Option<String> {
        session
            .doc
            .resources
            .iter()
            .find(|(name, bytes)| name.ends_with(&self.file_name) && bytes.as_slice() == self.png.as_slice() && session.images.contains_key(*name))
            .map(|(name, _)| name.clone())
    }

    /// The name of the resource holding the picture, added inside the caller's edit unless the project has it
    pub(crate) fn add_to(self, session: &mut Session) -> Result<String> {
        match self.held_by(session) {
            Some(name) => Ok(name),
            None => session.add_image_resource(&self.file_name, self.png.to_vec()),
        }
    }
}

fn encode(map: &LibraryNormalMap) -> Result<Vec<u8>> {
    let pixels = map.render(SIZE_PX as usize, SUPERSAMPLING);
    let samples: Vec<u16> = pixels
        .iter()
        .flat_map(|texel| {
            let [x, y, z] = texel.normal.map(|part| part * 0.5 + 0.5);
            [x, y, z, texel.coverage].map(sample16)
        })
        .collect();
    let (png, _) =
        texturecraft_formats::rgba16_resource(SIZE_PX, SIZE_PX, &samples).map_err(|error| EngineError::Other(format!("normal map {}: {error}", map.id)))?;
    Ok(png)
}

/// A 0..1 value as a 16-bit sample
fn sample16(value: f32) -> u16 {
    (value.clamp(0.0, 1.0) * f32::from(u16::MAX)).round() as u16
}

#[cfg(test)]
mod tests {
    use texturecraft_paint::normal_maps;

    use super::*;

    #[test]
    fn a_map_is_encoded_once() {
        let map = &normal_maps::library()[0];
        let first = NormalMapPicture::of(map).unwrap();
        let again = NormalMapPicture::of(map).unwrap();

        assert!(Arc::ptr_eq(&first.png, &again.png));
    }
}
