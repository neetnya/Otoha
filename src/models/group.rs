use serde::{Deserialize, Serialize};

use crate::models::track::Track;

fn default_group_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn default_group_name() -> String {
    "默认分组".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Group {
    #[serde(default = "default_group_id")]
    pub id: String,
    #[serde(default = "default_group_name")]
    pub name: String,
    #[serde(default)]
    pub tracks: Vec<Track>,

    // ---- 每分组独立记忆播放位置 ----
    #[serde(default)]
    pub last_track_path: Option<String>,
    #[serde(default)]
    pub last_position_seconds: f64,

    /// 一次性打乱后的顺序（存放曲目路径）；None/空表示未打乱。
    #[serde(default)]
    pub shuffled_order: Option<Vec<String>>,
}

impl Group {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            id: default_group_id(),
            name: name.into(),
            tracks: Vec::new(),
            last_track_path: None,
            last_position_seconds: 0.0,
            shuffled_order: None,
        }
    }

    pub fn is_shuffled(&self) -> bool {
        self.shuffled_order
            .as_ref()
            .map(|v| !v.is_empty())
            .unwrap_or(false)
    }

    pub fn contains_path(&self, path: &str) -> bool {
        self.tracks
            .iter()
            .any(|t| t.path.eq_ignore_ascii_case(path))
    }
}
