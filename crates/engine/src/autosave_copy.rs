use serde::Serialize;

/// One autosave copy of a folder, as `project.autosaves` lists it
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AutosaveCopy {
    pub(crate) path: String,
    pub(crate) name: String,
    /// RFC 3339, UTC
    pub(crate) modified: String,
    pub(crate) saved_project: Option<String>,
    /// True while the copy may hold work the saved project lacks
    pub(crate) newer: bool,
}
