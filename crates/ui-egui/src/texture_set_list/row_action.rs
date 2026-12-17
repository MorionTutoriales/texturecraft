use super::RowEdit;

/// What a set row asks for once it has drawn
#[derive(Clone, Copy)]
pub(super) enum RowAction {
    Select,
    ToggleVisible,
    /// Alt+click on the eye: only this set shows, or every set again
    Solo,
    Resize(u32),
    Edit(RowEdit),
    ResetName,
    ToggleFold,
}
