use serde_json::Value;
use texturecraft_core::Channel;
use texturecraft_paint::normal_maps::LibraryNormalMap;

use crate::commands::{bad, strp};
use crate::normal_map_cmds::map_param;
use crate::{Result, Session};

/// What a new decal projects
pub(crate) enum DecalImage {
    /// An image resource of the project, by name
    Resource(String),
    /// A library normal map, added to the project with the decal
    NormalMap(&'static LibraryNormalMap),
}

impl DecalImage {
    /// The params' `image` or `normalMap`, and the image's width over its height
    pub(crate) fn param(session: &Session, command: &str, params: &Value) -> Result<(DecalImage, f32)> {
        if params.get("normalMap").is_some() {
            if params.get("image").is_some() {
                return Err(bad(command, "give `image` or `normalMap`, not both"));
            }

            let map = map_param(command, params, "normalMap")?;

            // Library maps are square
            return Ok((DecalImage::NormalMap(map), 1.0));
        }

        let image = strp(params, "image").ok_or_else(|| bad(command, "`image` or `normalMap` is required"))?.to_string();
        let resource = session.images.get(&image).ok_or_else(|| bad(command, format!("no image resource `{image}` (import it first)")))?;
        let aspect = resource.width as f32 / resource.height.max(1) as f32;
        Ok((DecalImage::Resource(image), aspect))
    }

    pub(crate) fn default_channel(&self) -> Channel {
        match self {
            DecalImage::Resource(_) => Channel::BaseColor,
            DecalImage::NormalMap(_) => Channel::Normal,
        }
    }

    /// The name a decal layer takes when the params give none
    pub(crate) fn layer_name(&self) -> String {
        match self {
            DecalImage::Resource(image) => std::path::Path::new(image).file_stem().and_then(|stem| stem.to_str()).unwrap_or("Decal").to_string(),
            DecalImage::NormalMap(map) => map.label.to_string(),
        }
    }
}
