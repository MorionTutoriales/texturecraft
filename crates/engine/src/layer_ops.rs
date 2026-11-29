//! Layer clipboard (copy, cut, paste across texture sets), flatten, and resampling of painted
//! pixels when a texture set changes size.

use std::collections::BTreeSet;

use serde_json::{Value, json};
use texturecraft_compose::FlattenFolderError;
use texturecraft_compose::eval::FlatTile;
use texturecraft_core::{
    Channel, ChannelKind, ContentsOffset, Effect, EffectKind, Fill, Filtering, Layer, LayerId, LayerKind, Mask, MaskBackground, Project, Sampling, Source,
};
use texturecraft_formats::DecodedImage;
use texturecraft_texel::{TILE, TileImage, from_u16, from_u16_signed, linear_to_srgb, to_u16};

use crate::commands::{CommandSpec, boolp, has_layer, layer_param};
use crate::session::{Document, StackTarget};
use crate::{EngineError, Result, Session, cmd};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!("layer.copy", "Copy layer(s)", ["Layers"], Some("Ctrl+C"), "{layer?}", has_layer, copy),
        cmd!("layer.cut", "Cut layer(s)", ["Layers"], Some("Ctrl+X"), "{layer?}", has_layer, cut),
        cmd!("layer.paste", "Paste layer(s)", ["Layers"], Some("Ctrl+V"), "{} — above the selection, in the active texture set", can_paste, paste),
        cmd!(
            "layer.flatten",
            "Flatten layer",
            ["Layers"],
            Some("Ctrl+M"),
            "{layer?} — a fill or masked paint layer becomes a plain paint layer; a folder becomes a new fill layer above it holding one image per channel (its mask baked into a painted mask) and is hidden",
            has_layer,
            flatten
        ),
        cmd!(
            "layer.instantiateAll",
            "Instantiate across texture sets",
            ["Layers"],
            Some("Ctrl+Shift+D"),
            "{layer?, copy?: bool} — a linked instance of the layer on top of every other texture set (`copy`: independent copies)",
            has_layer,
            to_all_sets
        ),
    ]
}

fn can_paste(s: &Session) -> std::result::Result<(), String> {
    match &s.clipboard {
        Some((doc, id)) if doc.project.layers.contains_key(id) => Ok(()),
        Some(_) => Err("the clipboard holds an effect (effect.paste)".into()),
        None => Err("the layer clipboard is empty".into()),
    }
}

/// Encoded "nothing painted" texel for a channel image (value 0, coverage 0).
pub(crate) fn empty_texel(c: Channel) -> Vec<u16> {
    let zero = if c.kind() == ChannelKind::Signed { texturecraft_texel::to_u16_signed(0.0) } else { 0 };
    let mut v = vec![zero; c.components()];
    v.push(0);
    v
}

pub(crate) fn fit(img: &TileImage, (w, h): (u32, u32), empty: &[u16]) -> TileImage {
    if (img.width(), img.height()) == (w, h) { img.clone() } else { img.resampled(w, h, empty) }
}

/// Copy layer `id` of document `src` (recursively, with pixels) into the session's texture set
/// `ts`, above `above` (or inside it when `inside`). Pixels are resampled to the target set's
/// resolution. Returns the new id.
pub(crate) fn copy_tree(src: &Document, id: LayerId, s: &mut Document, ts: usize, above: Option<LayerId>, inside: bool, depth: usize) -> Result<LayerId> {
    if depth > texturecraft_core::project::MAX_DEPTH {
        return Err(EngineError::Other("layer groups nested too deeply".into()));
    }

    let size = s.project.texture_set(ts)?.size();
    let channels = s.project.texture_set(ts)?.channel_list();
    let layer = src.project.layer(id)?;
    let new = s.project.alloc_id();
    let mut copy = layer.clone();
    copy.id = new;

    // Channels absent from the target set stay disabled
    copy.channels.retain(|channel, _| channels.contains(channel));
    for effect in copy.mask.iter_mut().flat_map(|mask| &mut mask.effects).chain(&mut copy.content_effects) {
        let old = effect.id;
        effect.id = s.project.alloc_id();
        if let Some(image) = src.pixels.masks.get(&old) {
            s.pixels.masks.insert(effect.id, fit(image, size, &[0, 0]));
        }

        for &channel in &channels {
            if let Some(image) = src.pixels.layer(old, channel) {
                s.pixels.layers.insert((effect.id, channel), fit(image, size, &empty_texel(channel)));
            }
        }
    }

    if let LayerKind::Group { children, .. } = &mut copy.kind {
        children.clear();
    }

    for &channel in &channels {
        if let Some(image) = src.pixels.layer(id, channel) {
            s.pixels.layers.insert((new, channel), fit(image, size, &empty_texel(channel)));
        }
    }

    s.project.insert_layer(ts, copy, above, inside)?;
    let mut previous = None;
    for &child in layer.children() {
        let placed = copy_tree(src, child, s, ts, previous.or(Some(new)), previous.is_none(), depth + 1)?;
        previous = Some(placed);
    }

    if matches!(&layer.kind, LayerKind::Group { randomized, .. } if !randomized.is_empty()) {
        remap_seed_records(&src.project, &mut s.project, id, new)?;
    }

    Ok(new)
}

/// Retarget saved seed resets to the layers and effects of the new folder.
fn remap_seed_records(source: &texturecraft_core::Project, destination: &mut texturecraft_core::Project, original: LayerId, copy: LayerId) -> Result<()> {
    let mut pairs = vec![(original, copy)];
    let mut ids = std::collections::HashMap::new();
    while let Some((original, copy)) = pairs.pop() {
        let old = source.layer(original)?;
        let new = destination.layer(copy)?;
        ids.insert(original, copy);
        pairs.extend(old.children().iter().copied().zip(new.children().iter().copied()));

        fn effect_ids(layer: &texturecraft_core::Layer) -> impl Iterator<Item = LayerId> {
            layer.content_effects.iter().chain(layer.mask.iter().flat_map(|mask| &mask.effects)).map(|effect| effect.id)
        }

        ids.extend(effect_ids(old).zip(effect_ids(new)));
    }

    if let LayerKind::Group { randomized, .. } = &mut destination.layer_mut(copy)?.kind {
        randomized.retain_mut(|record| {
            let Some(layer) = ids.get(&record.layer) else { return false };
            record.layer = *layer;
            if let Some((source, _)) = &mut record.target {
                let Some(target) = ids.get(source) else { return false };
                *source = *target;
            }

            true
        });
    }

    Ok(())
}

fn copy(s: &mut Session, p: &Value) -> Result<Value> {
    let id = layer_param(s, "layer.copy", p)?;
    s.clipboard = Some((s.doc.clone(), id));
    Ok(json!({ "copied": id.0 }))
}

fn cut(s: &mut Session, p: &Value) -> Result<Value> {
    let id = layer_param(s, "layer.cut", p)?;
    s.clipboard = Some((s.doc.clone(), id));
    crate::execute(s, "layer.remove", &json!({ "layer": id.0 }))?;
    Ok(json!({ "cut": id.0 }))
}

fn paste(s: &mut Session, _: &Value) -> Result<Value> {
    let (src, id) = s.clipboard.clone().ok_or_else(|| EngineError::Other("the layer clipboard is empty".into()))?;
    let new = s.edit("Paste layer", |s| {
        let ts = s.ts();
        let sel = s.selected_layer();
        let inside = sel.and_then(|l| s.doc.project.layer(l).ok()).is_some_and(|l| l.is_group());
        let new = copy_tree(&src, id, &mut s.doc, ts, sel, inside, 0)?;
        s.select_one(ts, new);
        s.target = StackTarget::Content;
        Ok(new)
    })?;
    Ok(json!({ "layer": new.0 }))
}

fn to_all_sets(s: &mut Session, p: &Value) -> Result<Value> {
    let id = layer_param(s, "layer.instantiateAll", p)?;
    let (from, _, _) = s.doc.project.locate(id).ok_or_else(|| EngineError::Other("layer not in a stack".into()))?;
    let src = s.doc.clone();
    let copy = boolp(p, "copy").unwrap_or(false);
    let label = if copy { "Copy layer to all texture sets" } else { "Instantiate across texture sets" };
    let made = s.edit(label, |s| {
        let mut made = Vec::new();
        for ts in (0..s.set_count()).filter(|ts| *ts != from) {
            let new = if copy {
                copy_tree(&src, id, &mut s.doc, ts, None, false, 0)?
            } else {
                // On top of the set: clear its selection first
                s.select_none(ts);
                crate::instance_cmds::make_instance(s, id, ts)?
            };
            made.push(new.0);
        }
        Ok(made)
    })?;
    Ok(json!({ "layers": made }))
}

fn flatten(s: &mut Session, p: &Value) -> Result<Value> {
    let id = layer_param(s, "layer.flatten", p)?;
    let (ts, _, _) = s.doc.project.locate(id).ok_or_else(|| EngineError::Other("layer not in a stack".into()))?;
    let layer = s.doc.project.layer(id)?.clone();

    // An instance flattens what it draws into a plain layer of its own
    let content = s.doc.project.content_layer(id).cloned().ok_or_else(|| EngineError::Other("the instance's source is missing".into()))?;
    if content.is_group() {
        return flatten_folder(s, ts, &layer, &content);
    }

    s.update();
    let size = s.caches.get(ts).ok_or_else(|| EngineError::Other("texture set not ready".into()))?.size;
    let flat = s.flatten(ts, id).ok_or_else(|| EngineError::Other("nothing to flatten".into()))?;
    s.edit("Flatten layer", |s| {
        for channel in Channel::ALL {
            s.doc.pixels.layers.remove(&(id, channel));
        }
        let effects: Vec<LayerId> =
            layer.mask.iter().flat_map(|mask| mask.effects.iter()).chain(layer.content_effects.iter()).map(|effect| effect.id).collect();
        s.doc.pixels.masks.retain(|effect, _| !effects.contains(effect));
        s.doc.pixels.layers.retain(|(effect, _), _| !effects.contains(effect));

        for (channel, (tx, ty), data) in flat {
            let image = s.doc.pixels.layer_mut(id, channel, size);
            image.set_tile(tx, ty, Some(std::sync::Arc::new(data)));
        }

        let channels = s.doc.project.texture_set(ts)?.channel_list();
        let flattened = s.doc.project.layer_mut(id)?;
        flattened.kind = LayerKind::Paint;
        flattened.mask = None;
        flattened.content_effects.clear();
        flattened.height_mask = Default::default();
        flattened.channels = content.channels.into_iter().filter(|(channel, _)| channels.contains(channel)).collect();
        s.target = StackTarget::Content;
        Ok(())
    })?;
    Ok(json!({ "layer": id.0 }))
}

/// Flatten `folder` (drawing `drawn`: itself, or an instance's source) of texture set `ts` into a new fill layer above it, reading one image per channel it lays down, with its mask baked into a painted mask; the folder is hidden and kept, and the new layer shows only if the folder did
fn flatten_folder(s: &mut Session, ts: usize, folder: &Layer, drawn: &Layer) -> Result<Value> {
    // A single fill image would repeat on each UV tile
    if s.doc.project.texture_set(ts)?.uv_tiles.len() > 1 {
        return Err(EngineError::Other("flattening a folder of a texture set with several UV tiles is not supported yet".into()));
    }

    // Protect visible readers that would lose an anchor
    if folder.visible && anchor_read_outside(&s.doc.project, folder.id) {
        return Err(EngineError::Other("a layer outside the folder reads one of its anchor points: flattening would change it".into()));
    }

    s.update();
    let size = s.caches.get(ts).ok_or_else(|| EngineError::Other("texture set not ready".into()))?.size;
    let tiles: Vec<(u32, u32)> = s.caches.get(ts).map(|cache| cache.covered_tiles.iter().copied().collect()).unwrap_or_default();
    let flattened = s
        .with_inputs(ts, |inputs| Some(texturecraft_compose::flatten_folder(inputs, folder.id, &tiles)))
        .ok_or_else(|| EngineError::Other("texture set not ready".into()))?;
    let (content, mask) = flattened.map_err(|error| {
        EngineError::Other(match error {
            FlattenFolderError::NotAFolder => "nothing to flatten".into(),
            FlattenFolderError::ValueOutOfRange => "the folder's layers go past what an image holds: flattening would clip them".into(),
        })
    })?;
    let images = channel_images(content, size)?;
    if images.is_empty() {
        return Err(EngineError::Other("the folder shows nothing to flatten".into()));
    }

    let (flat, decoded_images) = s.edit("Flatten folder", |s| {
        let mut decoded_images = Vec::with_capacity(images.len());
        let mut fill = Fill { sampling: Sampling { filtering: Filtering::Nearest, alpha_coverage: true, ..Sampling::default() }, ..Fill::default() };
        for (channel, png, image) in images {
            let file_name = format!("{} flattened {}.png", folder.name, channel.id());
            let name = s.add_image_resource_bytes(&file_name, png)?;
            fill.sources.insert(channel, Source::image(name.clone()));
            decoded_images.push((name, crate::resource_cmds::decoded(image)));
        }

        // Cancel ancestor transforms so baked texels stay in place
        let around = s.doc.project.contents_around(folder.id);
        fill.projection = ContentsOffset::new(around.scale.recip(), -around.rotation).apply(&fill.projection);

        // Enabling a channel without an image would cover the stack with its default
        let channels: Vec<Channel> = fill.sources.keys().copied().collect();
        let mut layer = Layer::new(s.doc.project.alloc_id(), format!("{} (flattened)", folder.name), LayerKind::Fill(fill), &channels);
        layer.visible = folder.visible;
        for (channel, blend) in &mut layer.channels {
            blend.opacity = drawn.blend(*channel).map_or(1.0, |folder_blend| folder_blend.opacity);
        }
        if !mask.is_empty() {
            let paint = s.doc.project.alloc_id();
            let mut baked = Mask::new(MaskBackground::Black);
            baked.effects.push(Effect::new(paint, EffectKind::Paint));
            layer.mask = Some(baked);
            let image = s.doc.pixels.mask_mut(paint, size);
            for ((tx, ty), data) in mask {
                image.set_tile(tx, ty, Some(std::sync::Arc::new(data)));
            }
        }

        let flat = s.doc.project.insert_layer(ts, layer, Some(folder.id), false)?;
        s.doc.project.layer_mut(folder.id)?.visible = false;
        s.select_one(ts, flat);
        s.target = StackTarget::Content;
        Ok((flat, decoded_images))
    })?;

    // Cache decoded images only after the undoable document edit succeeds
    s.images.extend(decoded_images);

    Ok(json!({ "layer": flat.0 }))
}

/// Whether a layer staying on screen reads an anchor point that hiding folder `folder` (or folder instance) takes away
fn anchor_read_outside(project: &Project, folder: LayerId) -> bool {
    // Hiding the folder does not hide an instance's source row elsewhere
    let mut hidden = BTreeSet::new();
    let mut unvisited = vec![folder];
    while let Some(id) = unvisited.pop() {
        if hidden.insert(id) {
            unvisited.extend(project.layers.get(&id).into_iter().flat_map(|layer| layer.children().iter().copied()));
        }
    }

    // Track masks and content still drawn through outside instances
    let drawn_again: Vec<_> = project
        .locate(folder)
        .into_iter()
        .flat_map(|(ts, _, _)| project.walk(ts))
        .filter(|(id, _)| !hidden.contains(id) && project.layers.get(id).is_some_and(|layer| layer.instance_source().is_some()))
        .map(|(id, _)| mask_and_content_owners(project, id))
        .collect();

    let anchors = project.render_tree(&[folder]).into_iter().filter_map(|id| project.layers.get(&id)).flat_map(|layer| {
        let effects = layer.mask.iter().flat_map(|mask| mask.effects.iter()).chain(layer.content_effects.iter());
        effects.filter(|effect| matches!(effect.kind, EffectKind::Anchor)).map(|effect| (layer.id, effect.id))
    });

    anchors.into_iter().any(|(owner, anchor)| {
        project.anchor_readers(anchor).into_iter().any(|(reader, reading)| {
            !hidden.contains(&reader) || drawn_again.iter().any(|drawn| draws(project, drawn, reader, reading) && !draws(project, drawn, owner, Some(anchor)))
        })
    })
}

/// The layers whose masks and the layers whose content drawing layer `root` reads: an instance's own mask stands in for its source's
fn mask_and_content_owners(project: &Project, root: LayerId) -> (BTreeSet<LayerId>, BTreeSet<LayerId>) {
    let (mut masks, mut contents, mut visited) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let mut unvisited = vec![root];
    while let Some(id) = unvisited.pop() {
        if !visited.insert(id) {
            continue;
        }

        masks.insert(project.mask_owner(id));
        if let Some(content) = project.content_layer(id) {
            contents.insert(content.id);
            unvisited.extend(content.children().iter().copied());
        }
    }
    (masks, contents)
}

/// Whether a draw reading `owners` (see [`mask_and_content_owners`]) includes `effect` of layer `layer`, or the layer's own fill when None
fn draws(project: &Project, (masks, contents): &(BTreeSet<LayerId>, BTreeSet<LayerId>), layer: LayerId, effect: Option<LayerId>) -> bool {
    let mask = project.layers.get(&layer).and_then(|layer| layer.mask.as_ref());
    let in_mask = mask.is_some_and(|mask| mask.effects.iter().any(|other| Some(other.id) == effect));
    if in_mask { masks.contains(&layer) } else { contents.contains(&layer) }
}

/// One flattened tile of a channel: (tile, value + coverage data)
type ChannelTile = ((u32, u32), Vec<u16>);

/// Flattened tiles as one 16-bit RGBA PNG per channel and its decoded pixels (straight values as a fill reads them, coverage in the alpha), in channel order
fn channel_images(tiles: Vec<FlatTile>, size: (u32, u32)) -> Result<Vec<(Channel, Vec<u8>, DecodedImage)>> {
    let (width, height) = size;
    let mut by_channel: std::collections::BTreeMap<Channel, Vec<ChannelTile>> = Default::default();
    for (channel, tile, data) in tiles {
        by_channel.entry(channel).or_default().push((tile, data));
    }

    by_channel
        .into_iter()
        .map(|(channel, tiles)| {
            let comps = channel.components();
            let mut rgba = vec![0u16; width as usize * height as usize * 4];
            for ((tx, ty), data) in tiles {
                for (offset, texel) in data.chunks_exact(comps + 1).enumerate() {
                    let (x, y) = (tx * TILE + offset as u32 % TILE, ty * TILE + offset as u32 / TILE);
                    let coverage = texel.get(comps).copied().map_or(0.0, from_u16);
                    if x >= width || y >= height || coverage <= 0.0 {
                        continue;
                    }

                    let straight = |i: usize| {
                        let premultiplied = texel.get(i).copied().unwrap_or(0);
                        let value = if channel.kind() == ChannelKind::Signed { from_u16_signed(premultiplied) } else { from_u16(premultiplied) };
                        value / coverage
                    };
                    let rgb = match channel.kind() {
                        ChannelKind::Color => [0, 1, 2].map(|i| linear_to_srgb(straight(i))),
                        ChannelKind::NormalMap => [0, 1, 2].map(straight),
                        ChannelKind::Scalar => [straight(0); 3],

                        // A fill reads a signed channel's image gray as -1..1
                        ChannelKind::Signed => [(straight(0) + 1.0) * 0.5; 3],
                    };
                    let start = (y as usize * width as usize + x as usize) * 4;
                    if let Some(pixel) = rgba.get_mut(start..start + 4) {
                        pixel.copy_from_slice(&[to_u16(rgb[0]), to_u16(rgb[1]), to_u16(rgb[2]), to_u16(coverage)]);
                    }
                }
            }
            let (png, image) = texturecraft_formats::rgba16_resource(width, height, &rgba)
                .map_err(|error| EngineError::Other(format!("flattened {}: {error}", channel.id())))?;
            Ok((channel, png, image))
        })
        .collect()
}

impl Session {
    /// Layer `id` of texture set `ts` alone (content times mask) as premultiplied tiles per
    /// channel over the set's covered tiles. None for folders or a set not ready.
    pub(crate) fn flatten(&self, ts: usize, id: LayerId) -> Option<Vec<texturecraft_compose::eval::FlatTile>> {
        let tiles: Vec<(u32, u32)> = self.caches.get(ts)?.covered_tiles.iter().copied().collect();
        self.with_inputs(ts, |inp| texturecraft_compose::flatten_layer(inp, id, &tiles))
    }
}

/// Resample every painted image of texture set `ts` to `size` (after a size change).
pub(crate) fn resample_set(doc: &mut Document, ts: usize, size: (u32, u32)) {
    map_set_images(doc, ts, |img, empty| fit(img, size, empty));
}

/// Replace every painted image of texture set `ts` (layers, content and mask paint effects) by
/// `f(image, empty texel)`.
pub(crate) fn map_set_images(doc: &mut Document, ts: usize, f: impl Fn(&TileImage, &[u16]) -> TileImage) {
    let ids: Vec<LayerId> = doc.project.walk(ts).into_iter().map(|(id, _)| id).collect();
    let effect_ids: Vec<LayerId> = ids
        .iter()
        .filter_map(|id| doc.project.layers.get(id))
        .flat_map(|l| l.mask.iter().flat_map(|m| m.effects.iter()).chain(l.content_effects.iter()).map(|e| e.id))
        .collect();
    for ((id, c), img) in doc.pixels.layers.iter_mut() {
        if ids.contains(id) || effect_ids.contains(id) {
            *img = f(img, &empty_texel(*c));
        }
    }
    for (id, img) in doc.pixels.masks.iter_mut() {
        if effect_ids.contains(id) {
            *img = f(img, &[0, 0]);
        }
    }
}
