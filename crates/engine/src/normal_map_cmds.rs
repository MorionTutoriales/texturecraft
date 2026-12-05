//! The library normal maps as project images: a map is rendered when it is first used and kept in the project like any image resource, transparent around its shape

use serde_json::{Value, json};
use texturecraft_paint::normal_maps::{self, LibraryNormalMap};

use crate::commands::{CommandSpec, always, bad, strp};
use crate::normal_map_picture::NormalMapPicture;
use crate::{Result, Session, cmd};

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
    let picture = NormalMapPicture::of(map)?;
    let name = match picture.held_by(session) {
        Some(name) => name,
        None => session.edit("Add library normal map", |session| picture.add_to(session))?,
    };
    Ok(json!({ "name": name }))
}
