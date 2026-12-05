use super::DisplayKind;

/// What a prepared preview reads back
pub(super) enum Output {
    Maps(Vec<DisplayKind>),
    Thumbnail { mask: bool },
}
