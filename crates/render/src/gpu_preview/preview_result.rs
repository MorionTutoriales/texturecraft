use super::DisplayMaps;

/// A finished preview: display maps, or a thumbnail as (width, height, straight RGBA8)
pub enum PreviewResult {
    Maps(DisplayMaps),
    Thumbnail(u32, u32, Vec<u8>),
}
