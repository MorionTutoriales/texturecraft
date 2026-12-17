//! New Project's texture set for each UV tile.

use texturecraft_engine::Session;
use texturecraft_engine::core::project::UV_TILE_SETS_VERSION;
use texturecraft_engine::formats::load_project_bytes;

/// Material "Body" with a quad in UV tile 1001 and one in 1002, then "Eyes" in 1001
const TILED_OBJ: &str = "\
v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nv 2 0 0\nv 3 0 0\nv 3 1 0\nv 2 1 0\nv 0 2 0\nv 1 2 0\nv 1 3 0\n\
vt 0.1 0.1\nvt 0.9 0.1\nvt 0.9 0.9\nvt 0.1 0.9\nvt 1.1 0.1\nvt 1.9 0.1\nvt 1.9 0.9\nvt 1.1 0.9\nvt 0.2 0.2\nvt 0.8 0.2\nvt 0.5 0.8\n\
usemtl Body\nf 5/5 6/6 7/7 8/8\nf 1/1 2/2 3/3 4/4\n\
usemtl Eyes\nf 9/9 10/10 11/11\n";

/// (name, UV tiles) of each texture set
fn sets(session: &Session) -> Vec<(String, Vec<u32>)> {
    session.project().texture_sets.iter().map(|set| (set.name.clone(), set.uv_tiles.clone())).collect()
}

#[test]
fn a_texture_set_for_each_uv_tile_stays_through_saving_and_reimporting() {
    let session = Session::from_mesh_bytes_set_per_uv_tile("tiled.obj", TILED_OBJ.as_bytes(), 128, "tiled").unwrap();
    let made = sets(&session);
    assert_eq!(made, [("Body.1001".to_string(), vec![1001]), ("Body.1002".to_string(), vec![1002]), ("Eyes.1001".to_string(), vec![1001])]);

    let bytes = session.to_project_bytes().unwrap();
    assert!(load_project_bytes(&bytes).unwrap().project.format_version >= UV_TILE_SETS_VERSION, "older versions would read one material for both tiles");
    let mut reopened = Session::from_project_bytes(&bytes).unwrap();
    assert_eq!(sets(&reopened), made);
    assert_eq!(reopened.mesh.materials, ["Body.1001", "Body.1002", "Eyes.1001"]);

    reopened.reimport_mesh(None, true).unwrap();
    assert_eq!(sets(&reopened), made);
}

#[test]
fn projects_without_it_keep_their_format_version() {
    let session = Session::from_mesh_bytes_with_uvs("tiled.obj", TILED_OBJ.as_bytes(), 128, "tiled", Some(true), false).unwrap();
    assert_eq!(sets(&session).iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["Body", "Eyes"]);

    let bytes = session.to_project_bytes().unwrap();
    assert!(load_project_bytes(&bytes).unwrap().project.format_version < UV_TILE_SETS_VERSION);
}
