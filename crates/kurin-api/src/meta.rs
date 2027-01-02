//! Server metadata and component capability table DTOs.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `GET /api/v1/meta` response body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetaResponse {
    pub version: String,
    pub components: BTreeMap<String, String>,
    pub capabilities: Value,
}

/// One typed row of the component capability table embedded in [`MetaResponse::capabilities`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CapabilityRow {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub distributions: Vec<String>,
    #[serde(default)]
    pub archs: Vec<String>,
    #[serde(default)]
    pub offline: String,
    #[serde(default)]
    pub zones: Vec<String>,
    #[serde(default)]
    pub ops: Vec<String>,
}

impl MetaResponse {
    /// Parse [`Self::capabilities`] into typed [`CapabilityRow`] entries.
    ///
    /// Non-array payloads or malformed rows are ignored rather than failing.
    pub fn parsed_capabilities(&self) -> Vec<CapabilityRow> {
        let Some(items) = self.capabilities.as_array() else {
            return Vec::new();
        };
        items
            .iter()
            .filter_map(|item| serde_json::from_value(item.clone()).ok())
            .collect()
    }
}
