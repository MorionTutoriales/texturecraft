//! The library normal maps as project images: a map is rendered when it is first used and kept in the project like any image resource, transparent around its shape

use serde_json::{Value, json};
use texturecraft_paint::normal_maps::{self, LibraryNormalMap};

use crate::commands::{CommandSpec, always, bad, strp};
use crate::{EngineError, Result, Session, cmd};

/// Resource names of library normal maps start with this
const PREFIX: &str = "normalmap_";
/// Resource names of library normal maps end with this: they are stored as PNG
const EXTENSION: &str = ".png";
/// Pixels per side a map is added at
const SIZE_PX: u32 = 512;
/// Samples per pixel side when a map is rendered, for smooth edges
const SUPERSAMPLING: usize = 2;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!("resource.normalMaps", "List library normal maps", [], None, "{} → {maps: [{id, label, category}]}", always, |_, _| Ok(list())),
        cmd!(
            "resource.normalMap",
            "Add library normal map",
            [],
            None,
            "{map: a library normal map's id or label (resource.normalMaps)} → {name} — adds the map to the project as an image resource, OpenGL normals and transparent around its shape (no undo step when the project has it already); place it with layer.add.decal, whose `normalMap` does both in one step",
            always,
            add
        ),
    ]
}

fn list() -> Value {
    let maps: Vec<Value> = normal_maps::library().iter().map(|map| json!({"id": map.id, "label": map.label, "category": map.category})).collect();
    json!({ "maps": maps })
}

/// The library map `key` of the params names
pub(crate) fn map_param(command: &str, params: &Value, key: &str) -> Result<&'static LibraryNormalMap> {
    let wanted = strp(params, key).ok_or_else(|| bad(command, format!("`{key}` is a library normal map's id or label")))?;
    normal_maps::find(wanted).ok_or_else(|| bad(command, format!("unknown library normal map `{wanted}` (see resource.normalMaps)")))
}

fn add(session: &mut Session, params: &Value) -> Result<Value> {
    let map = map_param("resource.normalMap", params, "map")?;
    let picture = Picture::of(map)?;
    let name = match picture.held_by(session) {
        Some(name) => name,
        None => session.edit("Add library normal map", |session| picture.add_to(session))?,
    };
    Ok(json!({ "name": name }))
}

/// A 0..1 value as a 16-bit sample
fn sample16(value: f32) -> u16 {
    (value.clamp(0.0, 1.0) * f32::from(u16::MAX)).round() as u16
}

/// A library map rendered as the image resource it becomes
pub(crate) struct Picture {
    file_name: String,
    png: Vec<u8>,
}

impl Picture {
    pub(crate) fn of(map: &LibraryNormalMap) -> Result<Picture> {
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
        Ok(Picture { file_name: format!("{PREFIX}{}{EXTENSION}", map.id), png })
    }

    /// The resource of `session` holding exactly this picture; an image of the user's with the same name does not count
    fn held_by(&self, session: &Session) -> Option<String> {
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
            None => session.add_image_resource(&self.file_name, self.png, texturecraft_formats::MAX_RESOURCE_TEXELS),
        }
    }
}
