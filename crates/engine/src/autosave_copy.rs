use serde::Serialize;

/// One autosave copy of a folder, as `project.autosaves` lists it
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutosaveCopy {
    pub path: String,
    pub name: String,
    /// RFC 3339, UTC
    pub modified: String,
    pub saved_project: Option<String>,
    /// True while the copy may hold work the saved project lacks
    pub newer: bool,
    /// The app run that wrote it ([`crate::session_marker::SessionMarker::id`])
    pub session: Option<String>,
}
