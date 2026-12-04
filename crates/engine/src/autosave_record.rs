use serde::{Deserialize, Serialize};

/// What is kept beside an autosave copy about where it came from
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AutosaveRecord {
    pub(crate) saved_project: Option<String>,
}
