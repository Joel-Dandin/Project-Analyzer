use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{IDEA_TITLE_LIMIT, IdeaStatus, truncate_markdown};

/// Recover unsaved board edits separately from saved ideas and scratchpads.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Recovery {
    scratchpads: BTreeMap<String, String>,
    ideas: BTreeMap<String, UnfinishedIdea>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct UnfinishedIdea {
    title: String,
    markdown: String,
    status: IdeaStatus,
    tags_text: String,
    project_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DraftUpdate {
    Scratchpad {
        id: String,
        value: Option<String>,
    },
    Idea {
        id: Option<u32>,
        value: Option<UnfinishedIdea>,
    },
}

impl Recovery {
    pub fn draft_count(&self) -> usize {
        self.scratchpads.len() + self.ideas.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.scratchpads.is_empty() && self.ideas.is_empty()
    }

    pub(super) fn prune_missing_ideas(&mut self, valid_ids: &BTreeSet<u32>) -> bool {
        let before = self.ideas.len();
        self.ideas.retain(|key, _| {
            key == "new" || key.parse::<u32>().is_ok_and(|id| valid_ids.contains(&id))
        });
        self.ideas.len() != before
    }

    pub(super) fn update(&mut self, draft: DraftUpdate) -> bool {
        match draft {
            DraftUpdate::Scratchpad { id, mut value } if !id.is_empty() && id.len() <= 131_072 => {
                if let Some(markdown) = &mut value {
                    truncate_markdown(markdown);
                }
                replace(&mut self.scratchpads, id, value)
            }
            DraftUpdate::Idea { id, mut value } => {
                if let Some(idea) = &mut value {
                    idea.title = idea.title.chars().take(IDEA_TITLE_LIMIT).collect();
                    truncate_markdown(&mut idea.markdown);
                    idea.tags_text = idea.tags_text.chars().take(2_048).collect();
                    if idea
                        .project_id
                        .as_ref()
                        .is_some_and(|id| id.len() > 131_072)
                    {
                        idea.project_id = None;
                    }
                }
                replace(
                    &mut self.ideas,
                    id.map_or_else(|| "new".into(), |id| id.to_string()),
                    value,
                )
            }
            _ => false,
        }
    }
}

fn replace<T: PartialEq>(map: &mut BTreeMap<String, T>, key: String, value: Option<T>) -> bool {
    if map.get(&key) == value.as_ref() {
        return false;
    }
    if let Some(value) = value {
        map.insert(key, value);
    } else {
        map.remove(&key);
    }
    true
}
