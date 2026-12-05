//! Library normal maps: added to the project as transparent images, and placed as decals that leave the surface around their shape alone

use serde_json::{Value, json};
use texturecraft_engine::core::{Channel, LayerId};
use texturecraft_engine::geom::primitives;
use texturecraft_engine::{Session, execute};

/// A cube with a fill layer holding a tilted normal, so anything a map changes shows
fn tilted_cube() -> Session {
    let mut session = Session::new_project("Normal maps", primitives::cube(2.0), "builtin:cube", None, 256).unwrap();
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(8, 8, image::Rgba([206, 128, 228, 255])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let tilted = session.import_resource_bytes("tilted.png", png).unwrap();
    let layer = execute(&mut session, "layer.add.fill", &json!({})).unwrap()["layer"].as_u64().unwrap();
    execute(&mut session, "layer.fill.set", &json!({"layer": layer, "channel": "normal", "enabled": true})).unwrap();
    execute(&mut session, "layer.fill.set", &json!({"layer": layer, "channel": "normal", "image": tilted})).unwrap();
    session
}

fn normals(session: &mut Session) -> Vec<[f32; 3]> {
    session.update();
    let composite = &session.caches[0].composite;
    (0..composite.height).flat_map(|y| (0..composite.resolution).map(move |x| (x, y))).map(|(x, y)| composite.value(Channel::Normal, x, y)).collect()
}

fn front_decal(map: &str) -> Value {
    json!({"normalMap": map, "position": [0, 0, 1], "normal": [0, 0, 1], "size": 1.0})
}

#[test]
fn every_listed_map_is_added_once_as_an_image_with_transparency() {
    let mut session = tilted_cube();
    let listed = execute(&mut session, "resource.normalMaps", &json!({})).unwrap();
    let maps = listed["maps"].as_array().unwrap();
    assert_eq!(maps.len(), texturecraft_engine::paint::normal_maps::library().len());

    for map in maps {
        let added = execute(&mut session, "resource.normalMap", &json!({"map": map["id"]})).unwrap();
        let name = added["name"].as_str().unwrap().to_string();
        let image = &session.images[&name];
        assert_eq!((image.width, image.height), (512, 512));

        let corner = image.sample(0.001, 0.001);
        let middle = image.sample(0.5, 0.5);
        assert_eq!(corner[3], 0.0, "{name}: transparent around the shape");
        assert_eq!(middle[3], 1.0, "{name}: opaque inside");

        let steps = session.history_labels().len();
        let again = execute(&mut session, "resource.normalMap", &json!({"map": map["label"]})).unwrap();
        assert_eq!(again["name"], added["name"]);
        assert_eq!(session.history_labels().len(), steps, "{name}: the project has it already");
    }
}

#[test]
fn an_image_that_took_the_maps_name_is_not_mistaken_for_it() {
    let mut session = tilted_cube();
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let own = session.import_resource_bytes("normalmap_dome.png", png).unwrap();

    let added = execute(&mut session, "resource.normalMap", &json!({"map": "dome"})).unwrap();

    assert_ne!(added["name"].as_str(), Some(own.as_str()));
    assert_eq!(session.images[&own].width, 2, "the imported image stays");
    let again = execute(&mut session, "resource.normalMap", &json!({"map": "dome"})).unwrap();
    assert_eq!(again, added);
}

#[test]
fn a_map_placed_as_a_decal_changes_only_its_shape_in_one_undo_step() {
    let mut session = tilted_cube();
    let before = normals(&mut session);
    let (steps, resources) = (session.history_labels().len(), session.doc.resources.len());

    let added = execute(&mut session, "layer.add.decal", &front_decal("button_round")).unwrap();

    let layer = session.doc.project.layer(LayerId(added["layer"].as_u64().unwrap())).unwrap();
    assert_eq!(layer.name, "Round button 1", "the layer takes the map's name");
    assert_eq!(layer.channels.keys().copied().collect::<Vec<_>>(), [Channel::Normal]);
    assert_eq!(session.history_labels().len(), steps + 1);
    let after = normals(&mut session);
    let changed = before.iter().zip(&after).filter(|(before, after)| before != after).count();
    assert!(changed > 0 && changed < before.len() / 10, "only the button's footprint changes: {changed} of {}", before.len());

    let reloaded = &mut Session::from_project_bytes(&session.to_project_bytes().unwrap()).unwrap();
    assert_eq!(normals(reloaded), after, "a saved project shows the same normals");

    execute(&mut session, "layer.add.decal", &front_decal("button_round")).unwrap();
    assert_eq!(session.doc.resources.len(), resources + 1, "a second placement reuses the image");

    session.undo().unwrap();
    session.undo().unwrap();
    assert_eq!(session.doc.resources.len(), resources, "undo takes the image back too");
    assert_eq!(normals(&mut session), before);
}

#[test]
fn a_decal_refuses_an_unknown_map_another_channel_or_two_images_and_changes_nothing() {
    let mut session = tilted_cube();
    let (steps, resources) = (session.history_labels().len(), session.doc.resources.len());
    let mut other_channel = front_decal("dome");
    other_channel["channel"] = json!("baseColor");
    let mut as_mask = front_decal("dome");
    as_mask["channel"] = json!("mask");
    let mut both = front_decal("dome");
    both["image"] = json!("tilted.png");
    let mut not_a_name = front_decal("dome");
    not_a_name["normalMap"] = json!(7);

    for params in [front_decal("nope"), other_channel, as_mask, both, not_a_name] {
        assert!(execute(&mut session, "layer.add.decal", &params).is_err(), "{params}");
        assert_eq!((session.history_labels().len(), session.doc.resources.len()), (steps, resources), "{params}");
    }
    assert!(execute(&mut session, "resource.normalMap", &json!({"map": "nope"})).is_err());
}
