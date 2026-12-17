use std::collections::BTreeSet;

/// Which modifier keys were held for a click on a row
#[derive(Clone, Copy, Default)]
pub(crate) struct Click {
    /// Ctrl (Cmd on macOS): add the row to the selection or take it out
    pub(crate) toggle: bool,
    /// Shift: select everything between the row last clicked and this one
    pub(crate) range: bool,
}

/// The texture sets, or the UV tiles of the current set, picked together in the list. The project only knows the
/// current set; the rest of a selection is the list's own state, so picking stays outside undo.
#[derive(Clone, Default)]
pub(crate) struct Picked {
    /// Sets picked together, the current one among them; empty while only the current set is selected
    sets: BTreeSet<usize>,
    /// The set a Shift range starts from
    set_anchor: usize,
    /// UV tiles picked together, the picked one among them; empty while only one tile is selected
    tiles: BTreeSet<u32>,
    /// The tile a Shift range starts from
    tile_anchor: Option<u32>,
}

impl Picked {
    /// A click on set `index` while `current` is the current set; returns the set to make current
    pub(crate) fn click_set(&mut self, index: usize, current: usize, click: Click) -> usize {
        self.tiles.clear();
        self.tile_anchor = None;
        if click.range {
            let from = if self.sets.is_empty() { current } else { self.set_anchor };
            self.sets = (from.min(index)..=from.max(index)).collect();
            self.set_anchor = from;
        } else if click.toggle {
            let mut sets = if self.sets.is_empty() { BTreeSet::from([current]) } else { std::mem::take(&mut self.sets) };
            if sets.contains(&index) && sets.len() > 1 {
                sets.remove(&index);
            } else {
                sets.insert(index);
            }
            self.sets = sets;
            self.set_anchor = index;
        } else {
            self.sets.clear();
            self.set_anchor = index;
            return index;
        }

        // Taking the current set out of the selection hands the role to the lowest one left
        let next = if self.sets.contains(&index) { index } else { self.sets.first().copied().unwrap_or(index) };
        if self.sets.len() < 2 {
            self.sets.clear();
        }
        next
    }

    /// The sets a change to "the selection" applies to: the picked ones, else just the current set
    pub(crate) fn sets(&self, current: usize, count: usize) -> Vec<usize> {
        if self.sets.len() > 1 && self.sets.contains(&current) {
            return self.sets.iter().copied().filter(|index| *index < count).collect();
        }

        vec![current]
    }

    /// A click on a UV tile row of `set`, `tiles` being the tiles of that set in list order and `picked` the tile
    /// selected before. Returns the tile now selected.
    pub(crate) fn click_tile(&mut self, set: usize, current: usize, tiles: &[u32], picked: Option<(usize, u32)>, udim: u32, click: Click) -> u32 {
        self.sets.clear();
        self.set_anchor = set;

        // A click on another set's tile starts over there
        let before = picked.filter(|(picked_set, _)| *picked_set == set && set == current).map(|(_, tile)| tile);
        let Some(before) = before else {
            self.tiles.clear();
            self.tile_anchor = Some(udim);
            return udim;
        };

        if click.range {
            let from = self.tile_anchor.unwrap_or(before);
            let position = |tile: u32| tiles.iter().position(|candidate| *candidate == tile);
            if let (Some(a), Some(b)) = (position(from), position(udim)) {
                self.tiles = tiles[a.min(b)..=a.max(b)].iter().copied().collect();
                self.tile_anchor = Some(from);
            }
        } else if click.toggle {
            let mut picked_tiles = if self.tiles.is_empty() { BTreeSet::from([before]) } else { std::mem::take(&mut self.tiles) };
            if picked_tiles.contains(&udim) && picked_tiles.len() > 1 {
                picked_tiles.remove(&udim);
            } else {
                picked_tiles.insert(udim);
            }
            self.tiles = picked_tiles;
            self.tile_anchor = Some(udim);
        } else {
            self.tiles.clear();
            self.tile_anchor = Some(udim);
            return udim;
        }

        let next = if self.tiles.contains(&udim) { udim } else { self.tiles.first().copied().unwrap_or(udim) };
        if self.tiles.len() < 2 {
            self.tiles.clear();
        }
        next
    }

    /// The UV tiles a change applies to: the picked ones of `set`, else just `tile`
    pub(crate) fn tiles(&self, tile: u32, available: &[u32]) -> Vec<u32> {
        if self.tiles.len() > 1 && self.tiles.contains(&tile) {
            return available.iter().copied().filter(|udim| self.tiles.contains(udim)).collect();
        }

        vec![tile]
    }

    /// Whether set `index` is one of several picked sets
    pub(crate) fn has_set(&self, index: usize) -> bool {
        self.sets.len() > 1 && self.sets.contains(&index)
    }

    /// Whether `udim` is one of several picked tiles
    pub(crate) fn has_tile(&self, udim: u32) -> bool {
        self.tiles.len() > 1 && self.tiles.contains(&udim)
    }

    /// Forget a selection that no longer fits the list: sets that are gone, a current set outside it, tiles the set lost
    pub(crate) fn retain(&mut self, current: usize, set_count: usize, tiles: &[u32], tile_picked: bool) {
        self.sets.retain(|index| *index < set_count);
        if self.sets.len() < 2 || !self.sets.contains(&current) {
            self.sets.clear();
        }

        self.tiles.retain(|udim| tiles.contains(udim));
        if self.tiles.len() < 2 || !tile_picked {
            self.tiles.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOGGLE: Click = Click { toggle: true, range: false };
    const RANGE: Click = Click { toggle: false, range: true };
    const PLAIN: Click = Click { toggle: false, range: false };

    #[test]
    fn shift_picks_every_set_between_the_current_one_and_the_click() {
        let mut picked = Picked::default();
        assert_eq!(picked.click_set(3, 1, RANGE), 3);
        assert_eq!(picked.sets(3, 6), vec![1, 2, 3]);

        // The range keeps its far end while the click moves
        assert_eq!(picked.click_set(5, 3, RANGE), 5);
        assert_eq!(picked.sets(5, 6), vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn ctrl_adds_a_set_and_takes_it_out_again() {
        let mut picked = Picked::default();
        assert_eq!(picked.click_set(2, 0, TOGGLE), 2);
        assert_eq!(picked.sets(2, 4), vec![0, 2]);

        assert_eq!(picked.click_set(2, 2, TOGGLE), 0, "taking the current set out hands the role to one still picked");
        assert_eq!(picked.sets(0, 4), vec![0], "one set left is a plain selection");
    }

    #[test]
    fn a_plain_click_ends_a_selection() {
        let mut picked = Picked::default();
        picked.click_set(2, 0, RANGE);
        assert_eq!(picked.click_set(1, 2, PLAIN), 1);
        assert_eq!(picked.sets(1, 4), vec![1]);
    }

    #[test]
    fn a_change_applies_to_the_current_set_alone_unless_it_is_among_several() {
        let mut picked = Picked::default();
        picked.click_set(2, 0, RANGE);
        assert_eq!(picked.sets(2, 4), vec![0, 1, 2]);
        assert_eq!(picked.sets(3, 4), vec![3], "a current set outside the selection ends it");
    }

    #[test]
    fn a_selection_drops_sets_the_project_no_longer_has() {
        let mut picked = Picked::default();
        picked.click_set(3, 0, RANGE);
        picked.retain(3, 3, &[], false);
        assert!(!picked.has_set(3) && picked.sets(2, 3) == vec![2]);
    }

    #[test]
    fn tiles_pick_the_same_way_within_their_set() {
        let tiles = [1001, 1002, 1003, 1011];
        let mut picked = Picked::default();
        assert_eq!(picked.click_tile(0, 0, &tiles, Some((0, 1001)), 1003, RANGE), 1003);
        assert_eq!(picked.tiles(1003, &tiles), vec![1001, 1002, 1003]);

        assert_eq!(picked.click_tile(0, 0, &tiles, Some((0, 1003)), 1002, TOGGLE), 1001, "the tile taken out hands the role to one still picked");
        assert_eq!(picked.tiles(1001, &tiles), vec![1001, 1003], "Ctrl on a picked tile takes it out");
    }

    #[test]
    fn a_tile_of_another_set_starts_a_new_selection() {
        let tiles = [1001, 1002];
        let mut picked = Picked::default();
        picked.click_tile(0, 0, &tiles, Some((0, 1001)), 1002, RANGE);
        assert_eq!(picked.click_tile(1, 0, &tiles, Some((0, 1002)), 1001, RANGE), 1001);
        assert_eq!(picked.tiles(1001, &tiles), vec![1001]);
    }
}
