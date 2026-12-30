//! App-owned persistence. No annotation or scan report is written into a project.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    fs::{self, File},
    io::{self, BufReader, Write as _},
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context as _, Result, ensure};
use chrono::{DateTime, Utc};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::scanner::{ProjectKind, ScanReport};

mod drafts;
mod ideas;

pub use drafts::{DraftUpdate, Recovery};
pub use ideas::{IDEA_TITLE_LIMIT, Idea, IdeaDraft, IdeaStatus, MARKDOWN_LIMIT};
use ideas::{IdeaBoard, truncate_markdown};

const SCHEMA_VERSION: u32 = 4;
pub const VERSION_LIMIT: usize = 64;
pub const TODO_LIMIT: usize = 240;
pub const PATH_LIMIT: usize = 4_096;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tag {
    Planned,
    InProgress,
    Developing,
    OnHold,
    Completed,
    Archived,
    Cancelled,
    InReview,
}

impl Tag {
    pub const ALL: [Self; 8] = [
        Self::Planned,
        Self::InProgress,
        Self::Developing,
        Self::OnHold,
        Self::Completed,
        Self::Archived,
        Self::Cancelled,
        Self::InReview,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Planned => "Planned",
            Self::InProgress => "In progress",
            Self::Developing => "Developing",
            Self::OnHold => "On hold",
            Self::Completed => "Completed",
            Self::Archived => "Archived",
            Self::Cancelled => "Cancelled",
            Self::InReview => "In review",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Annotation {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub display_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub custom_path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub kind_override: String,
    pub description: String,
    pub tags: BTreeSet<Tag>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub custom_tags: BTreeSet<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    older_versions: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    status_history: Vec<StatusChange>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    todos: Vec<Todo>,
}

impl Annotation {
    pub fn versions(&self) -> impl Iterator<Item = &str> {
        (!self.version.is_empty())
            .then_some(self.version.as_str())
            .into_iter()
            .chain(self.older_versions.iter().map(String::as_str))
    }
    /// In order of saving, from oldest to newest.
    pub fn status_history(&self) -> &[StatusChange] {
        &self.status_history
    }

    pub fn todos(&self) -> &[Todo] {
        &self.todos
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StatusChange {
    pub at: DateTime<Utc>,
    pub previous: BTreeSet<Tag>,
    pub current: BTreeSet<Tag>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Todo {
    pub id: u64,
    pub title: String,
    pub completed: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ScanSummary {
    pub at: DateTime<Utc>,
    pub folders: Vec<PathBuf>,
    pub projects: usize,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Library {
    schema_version: u32,
    #[serde(default)]
    pub last_root: Option<PathBuf>,
    #[serde(default)]
    snapshot: Option<Arc<ScanReport>>,
    #[serde(default)]
    annotations: Arc<BTreeMap<String, Annotation>>,
    #[serde(default)]
    favorites: Arc<BTreeSet<String>>,
    #[serde(default, skip_serializing_if = "arc_map_empty")]
    scratchpads: Arc<BTreeMap<String, String>>,
    #[serde(default)]
    ideas: Arc<IdeaBoard>,
    #[serde(default, skip_serializing_if = "Recovery::is_empty")]
    recovery: Arc<Recovery>,
    // None means the dashboard predates multiple scan folders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folders: Option<Vec<PathBuf>>,
    #[serde(default)]
    scan_history: Vec<ScanSummary>,
    #[serde(default)]
    pub scan_pending: bool,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            last_root: None,
            snapshot: None,
            annotations: Arc::new(BTreeMap::new()),
            favorites: Arc::new(BTreeSet::new()),
            scratchpads: Arc::default(),
            ideas: Arc::default(),
            recovery: Arc::default(),
            folders: None,
            scan_history: Vec::new(),
            scan_pending: false,
        }
    }
}

fn arc_map_empty(map: &BTreeMap<String, String>) -> bool {
    map.is_empty()
}

impl Library {
    pub fn recovery(&self) -> &Recovery {
        &self.recovery
    }

    pub fn checkpoint(&mut self, draft: DraftUpdate) -> bool {
        if let DraftUpdate::Idea {
            id: Some(id),
            value: Some(_),
        } = &draft
            && self.idea(*id).is_none()
        {
            return false;
        }
        Arc::make_mut(&mut self.recovery).update(draft)
    }

    pub fn scratchpad(&self, project: &Path) -> &str {
        self.scratchpads
            .get(&path_key(project))
            .map_or("", String::as_str)
    }

    /// Project scratchpads are independent of notes, tasks, and the current scan.
    pub fn set_scratchpad(&mut self, project: &Path, mut markdown: String) -> bool {
        truncate_markdown(&mut markdown);
        let key = path_key(project);
        if self.scratchpads.get(&key).map_or("", String::as_str) == markdown {
            return false;
        }
        let scratchpads = Arc::make_mut(&mut self.scratchpads);
        if markdown.is_empty() {
            scratchpads.remove(&key);
        } else {
            scratchpads.insert(key, markdown);
        }
        true
    }

    pub fn ideas(&self) -> &[Idea] {
        self.ideas.entries()
    }

    pub fn idea(&self, id: u32) -> Option<&Idea> {
        self.ideas().iter().find(|idea| idea.id == id)
    }

    /// Returns the idea's ID and whether it changed, or None for an invalid draft or ID.
    pub fn save_idea(&mut self, id: Option<u32>, draft: IdeaDraft) -> Option<(u32, bool)> {
        Arc::make_mut(&mut self.ideas).save(id, draft)
    }

    pub fn remove_idea(&mut self, id: u32) -> bool {
        Arc::make_mut(&mut self.ideas).remove(id)
    }

    pub fn annotation(&self, project: &Path) -> Option<&Annotation> {
        self.annotations.get(&path_key(project))
    }

    /// Saves the editable fields without replacing the project's history or to-dos.
    /// Returns whether anything changed. Unchanged status sets are not logged.
    pub fn set_annotation(
        &mut self,
        project: &Path,
        description: String,
        tags: BTreeSet<Tag>,
        version: &str,
    ) -> bool {
        let key = path_key(project);
        let version: String = version.trim().chars().take(VERSION_LIMIT).collect();
        let unchanged = self.annotations.get(&key).map_or(
            description.is_empty() && tags.is_empty() && version.is_empty(),
            |entry| {
                entry.description == description && entry.tags == tags && entry.version == version
            },
        );
        if unchanged {
            return false;
        }
        let annotations = Arc::make_mut(&mut self.annotations);
        let entry = annotations.entry(key.clone()).or_default();
        if entry.tags != tags {
            entry.status_history.push(StatusChange {
                at: Utc::now(),
                previous: std::mem::replace(&mut entry.tags, tags),
                current: entry.tags.clone(),
            });
        }
        entry.description = description;
        entry.version = version;
        if *entry == Annotation::default() {
            annotations.remove(&key);
        }
        true
    }

    /// Set a dashboard-only alias; an empty name restores the detected name.
    pub fn set_display_name(&mut self, project: &Path, name: &str) -> bool {
        let name: String = name.trim().chars().take(120).collect();
        self.edit_annotation(project, |entry| {
            if entry.display_name == name {
                return false;
            }
            entry.display_name = name;
            true
        })
    }

    /// Set a dashboard-only path override; empty or matching detected path clears it.
    pub fn set_custom_path(&mut self, project: &Path, path: &str) -> bool {
        let custom_path = normalize_custom_path(project, path);
        self.edit_annotation(project, |entry| {
            if entry.custom_path == custom_path {
                return false;
            }
            entry.custom_path = custom_path;
            true
        })
    }

    /// Set a dashboard-only project type override; empty clears it.
    pub fn set_kind_override(&mut self, project: &Path, kind: &str) -> bool {
        let Some(kind_override) = normalize_kind_override(kind) else {
            return false;
        };
        self.edit_annotation(project, |entry| {
            if entry.kind_override == kind_override {
                return false;
            }
            entry.kind_override = kind_override;
            true
        })
    }

    /// Clear both custom path and project type overrides.
    pub fn reset_project_overrides(&mut self, project: &Path) -> bool {
        self.edit_annotation(project, |entry| {
            let mut changed = false;
            if !entry.custom_path.is_empty() {
                entry.custom_path.clear();
                changed = true;
            }
            if !entry.kind_override.is_empty() {
                entry.kind_override.clear();
                changed = true;
            }
            changed
        })
    }

    /// Atomically update display name, custom path, and project type override.
    pub fn set_project_details(
        &mut self,
        project: &Path,
        display_name: &str,
        path: &str,
        kind: &str,
    ) -> Result<bool> {
        let kind_override = normalize_kind_override(kind).context("Unknown project type.")?;
        let display_name: String = display_name.trim().chars().take(120).collect();
        let custom_path = normalize_custom_path(project, path);
        Ok(self.edit_annotation(project, |entry| {
            let mut changed = false;
            if entry.display_name != display_name {
                entry.display_name = display_name;
                changed = true;
            }
            if entry.custom_path != custom_path {
                entry.custom_path = custom_path;
                changed = true;
            }
            if entry.kind_override != kind_override {
                entry.kind_override = kind_override;
                changed = true;
            }
            changed
        }))
    }

    pub fn set_notes(&mut self, project: &Path, notes: String) -> bool {
        self.edit_annotation(project, |entry| {
            if entry.notes == notes {
                return false;
            }
            entry.notes = notes;
            true
        })
    }

    pub fn set_custom_tag(&mut self, project: &Path, tag: &str, present: bool) -> bool {
        let tag: String = tag.trim().chars().take(64).collect();
        if tag.is_empty() {
            return false;
        }
        self.edit_annotation(project, |entry| {
            if present {
                entry.custom_tags.insert(tag)
            } else {
                entry.custom_tags.remove(&tag)
            }
        })
    }

    pub fn set_version_label(&mut self, project: &Path, version: &str, present: bool) -> bool {
        let version: String = version.trim().chars().take(VERSION_LIMIT).collect();
        if version.is_empty() {
            return false;
        }
        self.edit_annotation(project, |entry| {
            if present {
                if entry.versions().any(|label| label == version) {
                    return false;
                }
                let previous = std::mem::replace(&mut entry.version, version);
                if !previous.is_empty() {
                    entry.older_versions.insert(0, previous);
                }
                true
            } else if entry.version == version {
                entry.version = if entry.older_versions.is_empty() {
                    String::new()
                } else {
                    entry.older_versions.remove(0)
                };
                true
            } else {
                let len = entry.older_versions.len();
                entry.older_versions.retain(|label| *label != version);
                entry.older_versions.len() != len
            }
        })
    }

    fn edit_annotation(
        &mut self,
        project: &Path,
        edit: impl FnOnce(&mut Annotation) -> bool,
    ) -> bool {
        let key = path_key(project);
        let annotations = Arc::make_mut(&mut self.annotations);
        let entry = annotations.entry(key.clone()).or_default();
        let changed = edit(entry);
        if *entry == Annotation::default() {
            annotations.remove(&key);
        }
        changed
    }

    pub fn add_todo(&mut self, project: &Path, title: &str) -> bool {
        let title: String = title.trim().chars().take(TODO_LIMIT).collect();
        if title.is_empty() {
            return false;
        }
        let todos = &mut Arc::make_mut(&mut self.annotations)
            .entry(path_key(project))
            .or_default()
            .todos;
        let Some(id) = todos
            .iter()
            .map(|todo| todo.id)
            .max()
            .unwrap_or(0)
            .checked_add(1)
        else {
            return false;
        };
        todos.push(Todo {
            id,
            title,
            completed: false,
        });
        true
    }

    pub fn set_todo_completed(&mut self, project: &Path, id: u64, completed: bool) -> bool {
        self.update_todo(project, id, |todos, index| {
            let todo = &mut todos[index];
            if todo.completed == completed {
                return false;
            }
            todo.completed = completed;
            true
        })
    }

    pub fn remove_todo(&mut self, project: &Path, id: u64) -> bool {
        self.update_todo(project, id, |todos, index| {
            todos.remove(index);
            true
        })
    }

    fn update_todo(
        &mut self,
        project: &Path,
        id: u64,
        update: impl FnOnce(&mut Vec<Todo>, usize) -> bool,
    ) -> bool {
        let key = path_key(project);
        let Some(index) = self
            .annotations
            .get(&key)
            .and_then(|entry| entry.todos.iter().position(|todo| todo.id == id))
        else {
            return false;
        };
        let annotations = Arc::make_mut(&mut self.annotations);
        let entry = annotations.get_mut(&key).expect("project has the to-do");
        let changed = update(&mut entry.todos, index);
        if *entry == Annotation::default() {
            annotations.remove(&key);
        }
        changed
    }

    pub fn is_favorite(&self, project: &Path) -> bool {
        self.favorites.contains(&path_key(project))
    }

    /// Favorites are independent of notes and the currently loaded workspace.
    /// Returns whether the stored preference changed.
    pub fn set_favorite(&mut self, project: &Path, favorite: bool) -> bool {
        let key = path_key(project);
        if self.favorites.contains(&key) == favorite {
            return false;
        }
        let favorites = Arc::make_mut(&mut self.favorites);
        if favorite {
            favorites.insert(key);
        } else {
            favorites.remove(&key);
        }
        true
    }

    pub fn snapshot(&self) -> Option<Arc<ScanReport>> {
        self.snapshot
            .as_ref()
            .filter(|report| self.last_root.as_ref() == Some(&report.root))
            .cloned()
    }

    pub fn folders(&self) -> &[PathBuf] {
        self.folders.as_deref().unwrap_or(self.last_root.as_slice())
    }

    pub fn set_folders(&mut self, folders: Vec<PathBuf>) {
        self.folders = Some(folders);
    }

    pub fn scan_history(&self) -> &[ScanSummary] {
        &self.scan_history
    }

    pub fn record_workspace_scan(&mut self, report: Arc<ScanReport>) {
        self.migrate_moved_projects(&report);
        self.scan_pending = false;
        if self.scan_history.len() >= 32 {
            self.scan_history.remove(0);
        }
        self.scan_history.push(ScanSummary {
            at: Utc::now(),
            folders: self.folders().to_vec(),
            projects: report.projects.len(),
            elapsed_ms: report.elapsed_ms,
        });
        self.record_scan(report);
    }

    fn migrate_moved_projects(&mut self, report: &ScanReport) {
        if self.annotations.is_empty() {
            return;
        }
        let detected_keys: BTreeSet<String> = report
            .projects
            .iter()
            .map(|project| path_key(&project.path))
            .collect();
        let detected_by_path: BTreeMap<String, String> = report
            .projects
            .iter()
            .map(|project| {
                (
                    comparable_path(&project.path.to_string_lossy()),
                    path_key(&project.path),
                )
            })
            .collect();
        let mut claimed = BTreeSet::new();
        let migrations: Vec<(String, String)> = self
            .annotations
            .iter()
            .filter_map(|(old_key, entry)| {
                if entry.custom_path.is_empty() || detected_keys.contains(old_key) {
                    return None;
                }
                let new_key = detected_by_path.get(&comparable_path(&entry.custom_path))?;
                if self.annotations.contains_key(new_key) || !claimed.insert(new_key.clone()) {
                    return None;
                }
                Some((old_key.clone(), new_key.clone()))
            })
            .collect();
        if migrations.is_empty() {
            return;
        }
        let annotations = Arc::make_mut(&mut self.annotations);
        for (old_key, new_key) in migrations {
            let Some(mut entry) = annotations.remove(&old_key) else {
                continue;
            };
            entry.custom_path.clear();
            if entry != Annotation::default() {
                annotations.insert(new_key.clone(), entry);
            }
            if self.favorites.contains(&old_key) {
                let favorites = Arc::make_mut(&mut self.favorites);
                favorites.remove(&old_key);
                favorites.insert(new_key.clone());
            }
            if self.scratchpads.contains_key(&old_key) && !self.scratchpads.contains_key(&new_key) {
                let scratchpads = Arc::make_mut(&mut self.scratchpads);
                if let Some(pad) = scratchpads.remove(&old_key) {
                    scratchpads.insert(new_key, pad);
                }
            }
        }
    }

    pub fn record_scan(&mut self, report: Arc<ScanReport>) {
        self.last_root = Some(report.root.clone());
        self.snapshot = Some(report);
    }
}

fn normalize_custom_path(project: &Path, path: &str) -> String {
    let trimmed: String = path.trim().chars().take(PATH_LIMIT).collect();
    if trimmed.is_empty() || trimmed == project.to_string_lossy() || trimmed == path_key(project) {
        String::new()
    } else {
        trimmed
    }
}

fn normalize_kind_override(kind: &str) -> Option<String> {
    let trimmed = kind.trim();
    if trimmed.is_empty() {
        Some(String::new())
    } else if ProjectKind::ALL.iter().any(|entry| entry.key() == trimmed) {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

fn comparable_path(raw: &str) -> String {
    #[cfg(windows)]
    {
        raw.replace('/', "\\").to_lowercase()
    }
    #[cfg(not(windows))]
    {
        raw.to_owned()
    }
}

pub fn path_key(path: &Path) -> String {
    if let Some(path) = path.to_str() {
        return path.to_owned();
    }
    // Scanned project paths are absolute. This prefix cannot collide with one.
    use fmt::Write as _;
    let raw = path.as_os_str().as_encoded_bytes();
    let mut key = String::with_capacity(8 + raw.len() * 2);
    key.push_str("@native:");
    for byte in raw {
        let _ = write!(key, "{byte:02x}");
    }
    key
}

#[derive(Clone, Debug)]
pub struct Store {
    path: PathBuf,
}

impl Store {
    #[cfg(all(target_os = "windows", feature = "gui"))]
    pub fn webview_data_dir(&self) -> PathBuf {
        let override_dir = std::env::var_os("PROJECT_ANALYSER_DATA_DIR");
        let cache_dir = ProjectDirs::from("org", "Workspace Tools", "Project Analyser")
            .map(|dirs| dirs.cache_dir().to_path_buf())
            .unwrap_or_else(|| self.path.parent().unwrap_or(Path::new(".")).to_path_buf());
        webview_dir_for(override_dir.as_deref(), &cache_dir)
    }

    pub fn data_dir(&self) -> Result<PathBuf> {
        self.path
            .parent()
            .map(Path::to_path_buf)
            .context("Dashboard data path has no parent directory")
    }

    pub fn for_user() -> Result<Self> {
        // Lets tests and portable installs keep dashboard.json away from the user profile.
        if let Some(dir) = std::env::var_os("PROJECT_ANALYSER_DATA_DIR") {
            return Ok(Self {
                path: PathBuf::from(dir).join("dashboard.json"),
            });
        }
        let dirs = ProjectDirs::from("org", "Workspace Tools", "Project Analyser")
            .context("No user application data directory is available")?;
        Ok(Self {
            path: dirs.data_local_dir().join("dashboard.json"),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Library> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Library::default()),
            Err(err) => return Err(err).context("Could not open dashboard data"),
        };
        let mut data: Library = serde_json::from_reader(BufReader::new(file))
            .context("Could not parse dashboard.json")?;
        ensure!(
            (1..=SCHEMA_VERSION).contains(&data.schema_version),
            "Dashboard data has unsupported schema version {}",
            data.schema_version
        );
        // Serde supplies defaults for newly added fields;
        // existing tags are not dated or assigned a made-up history entry.
        data.schema_version = SCHEMA_VERSION;
        if !data.recovery.is_empty() {
            let valid_ids: BTreeSet<u32> = data.ideas().iter().map(|idea| idea.id).collect();
            Arc::make_mut(&mut data.recovery).prune_missing_ideas(&valid_ids);
        }
        Ok(data)
    }

    pub fn save(&self, data: &Library) -> Result<()> {
        self.stage(data)?
            .persist(&self.path)
            .context("Could not replace dashboard.json")?;
        Ok(())
    }

    fn stage(&self, data: &Library) -> Result<NamedTempFile> {
        let parent = self.path.parent().context("Missing app data directory")?;
        fs::create_dir_all(parent).context("Could not create the app data directory")?;
        let mut temp = NamedTempFile::new_in(parent).context("Could not stage dashboard data")?;
        // Buffer writes: pretty-printing a large report emits many small fragments.
        {
            let mut writer = io::BufWriter::new(&mut temp);
            serde_json::to_writer_pretty(&mut writer, data)
                .context("Could not encode dashboard data")?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
        temp.as_file().sync_all()?;
        Ok(temp)
    }
}

#[cfg(any(all(target_os = "windows", feature = "gui"), test))]
fn webview_dir_for(override_dir: Option<&std::ffi::OsStr>, cache_dir: &Path) -> PathBuf {
    match override_dir {
        Some(dir) => PathBuf::from(dir).join("WebView2"),
        None => cache_dir.join("WebView2"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_and_webview_directories_follow_storage_location() -> Result<()> {
        let override_dir = PathBuf::from("portable-data");
        let store = Store {
            path: override_dir.join("dashboard.json"),
        };
        let cache_dir = PathBuf::from("user-cache");

        assert_eq!(store.data_dir()?, override_dir);
        assert_eq!(
            webview_dir_for(Some(std::ffi::OsStr::new("portable-data")), &cache_dir),
            PathBuf::from("portable-data/WebView2")
        );
        assert_eq!(
            webview_dir_for(None, &cache_dir),
            PathBuf::from("user-cache/WebView2")
        );
        Ok(())
    }

    #[test]
    fn migrates_v3_and_keeps_ideas_independent_of_projects_and_todos() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store {
            path: dir.path().join("dashboard.json"),
        };
        let project = dir.path().join("workspace").join("sample");
        let other = project.with_file_name("other");
        fs::write(
            store.path(),
            serde_json::to_vec(&serde_json::json!({
                "schema_version": 3,
                "annotations": { (path_key(&project)): { "notes": "Notes stay separate" } }
            }))?,
        )?;
        let mut data = store.load()?;
        assert_eq!(data.schema_version, 4);
        assert!(data.ideas().is_empty());
        assert_eq!(data.scratchpad(&project), "");
        assert!(data.add_todo(&project, "Do this"));
        assert!(data.set_scratchpad(&project, "# Scratchpad\n\n    indented  \n".into()));
        assert!(data.set_scratchpad(&other, "Separate board".into()));
        let mut draft = IdeaDraft {
            title: "  A new project  ".into(),
            markdown: "## Sketch\n- draft".into(),
            status: IdeaStatus::Raw,
            tags: BTreeSet::from([" prototype ".into()]),
            project_id: None,
        };
        let (id, true) = data.save_idea(None, draft.clone()).unwrap() else {
            panic!("not created")
        };
        let created = data.idea(id).unwrap().created_at;
        assert_eq!(data.save_idea(Some(id), draft.clone()), Some((id, false)));
        draft.status = IdeaStatus::Promoted;
        assert_eq!(data.save_idea(Some(id), draft.clone()), None);
        draft.project_id = Some(path_key(&project));
        assert_eq!(data.save_idea(Some(id), draft.clone()), Some((id, true)));
        data.set_folders(vec![]);
        store.save(&data)?;
        let mut data = store.load()?;
        let idea = data.idea(id).unwrap();
        assert_eq!(idea.draft.title, "A new project");
        assert_eq!(idea.draft.markdown, draft.markdown);
        assert_eq!(idea.draft.project_id, draft.project_id);
        assert_eq!(idea.draft.tags, BTreeSet::from(["prototype".into()]));
        assert_eq!(idea.created_at, created);
        assert!(idea.updated_at >= created);
        assert_eq!(
            data.scratchpad(&project),
            "# Scratchpad\n\n    indented  \n"
        );
        assert_eq!(data.scratchpad(&other), "Separate board");
        assert!(data.set_scratchpad(&project, String::new()));
        assert!(!data.set_scratchpad(&project, String::new()));
        assert_eq!(
            data.annotation(&project).unwrap().notes,
            "Notes stay separate"
        );
        assert_eq!(data.annotation(&project).unwrap().todos().len(), 1);
        assert!(data.remove_idea(id));
        assert!(!data.remove_idea(id));
        store.save(&data)?;
        let mut data = store.load()?;
        assert!(data.ideas().is_empty());
        assert_eq!(data.save_idea(None, draft), Some((id + 1, true)));
        let long = "界".repeat(MARKDOWN_LIMIT + 1);
        assert!(data.set_scratchpad(&project, long));
        assert_eq!(data.scratchpad(&project).chars().count(), MARKDOWN_LIMIT);
        Ok(())
    }

    #[test]
    fn migrates_v2_and_persists_new_annotations_and_scan_history() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store {
            path: dir.path().join("dashboard.json"),
        };
        let root = dir.path().join("workspace");
        let project = root.join("app");
        fs::write(
            store.path(),
            serde_json::to_vec(&serde_json::json!({
                "schema_version": 2,
                "last_root": root,
                "annotations": { (path_key(&project)): { "description": "Summary", "version": "v1", "tags": ["developing"] } }
            }))?,
        )?;

        let mut data = store.load()?;
        assert_eq!(data.folders(), std::slice::from_ref(&root));
        assert!(data.set_notes(&project, "Separate notes".into()));
        assert!(data.set_custom_tag(&project, " internal ", true));
        assert!(!data.set_custom_tag(&project, "internal", true));
        assert!(data.set_version_label(&project, "v2", true));
        assert!(data.set_version_label(&project, "v3", true));
        assert!(!data.set_version_label(&project, "v1", true));
        assert!(data.set_version_label(&project, "v3", false));
        data.set_folders(vec![root.clone(), dir.path().join("another")]);
        let report = Arc::new(ScanReport {
            root,
            projects: vec![],
            visited_directories: 1,
            skipped_entries: 0,
            elapsed_ms: 12,
        });
        data.scan_pending = true;
        store.save(&data)?;
        let mut data = store.load()?;
        assert!(data.scan_pending);
        data.record_workspace_scan(report);
        store.save(&data)?;
        let data = store.load()?;
        let entry = data.annotation(&project).unwrap();
        assert_eq!(entry.description, "Summary");
        assert_eq!(entry.notes, "Separate notes");
        assert_eq!(entry.custom_tags, BTreeSet::from(["internal".into()]));
        assert_eq!(entry.versions().collect::<Vec<_>>(), ["v2", "v1"]);
        assert_eq!(entry.tags, BTreeSet::from([Tag::Developing]));
        assert!(!data.scan_pending);
        assert_eq!(data.scan_history()[0].folders, data.folders());
        assert_eq!(data.scan_history()[0].elapsed_ms, 12);
        assert!(!project.exists());
        Ok(())
    }

    #[test]
    fn unfinished_edits_round_trip_without_changing_saved_ideas_or_scratchpads() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("project");
        let id = path_key(&path);
        let store = Store {
            path: dir.path().join("dashboard.json"),
        };
        let mut library = Library::default();
        library.set_scratchpad(&path, "Saved scratchpad".into());
        assert!(library.checkpoint(DraftUpdate::Scratchpad {
            id: id.clone(),
            value: Some("".into())
        }));
        let request = serde_json::json!({"kind": "idea", "id": null, "value": {
            "title": "", "markdown": "Unfinished idea", "status": "promoted", "tags_text": "raw,  "
        }});
        assert!(library.checkpoint(serde_json::from_value(request)?));
        store.save(&library)?;
        let mut library = store.load()?;
        let recovery = serde_json::to_value(library.recovery())?;
        assert_eq!(recovery["scratchpads"][&id], "");
        assert_eq!(recovery["ideas"]["new"]["markdown"], "Unfinished idea");
        assert_eq!(recovery["ideas"]["new"]["tags_text"], "raw,  ");
        assert_eq!(library.scratchpad(&path), "Saved scratchpad");
        assert!(library.ideas().is_empty());
        assert!(library.checkpoint(DraftUpdate::Scratchpad { id, value: None }));
        assert!(library.checkpoint(DraftUpdate::Idea {
            id: None,
            value: None
        }));
        assert!(library.recovery().is_empty());
        Ok(())
    }

    #[test]
    fn project_alias_round_trips_and_can_be_cleared() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store {
            path: dir.path().join("library.json"),
        };
        let project = dir.path().join("original");
        let mut library = Library::default();
        assert!(library.set_display_name(&project, "  Dashboard alias  "));
        assert!(!library.set_display_name(&project, "Dashboard alias"));
        store.save(&library)?;
        let mut library = store.load()?;
        assert_eq!(
            library.annotation(&project).unwrap().display_name,
            "Dashboard alias"
        );
        assert!(library.set_display_name(&project, "  "));
        assert!(library.annotation(&project).is_none());
        Ok(())
    }

    #[test]
    fn round_trips_and_replaces_state() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store {
            path: temp.path().join("dashboard").join("dashboard.json"),
        };
        let root = temp.path().join("workspace");
        let project = root.join("sample");
        let mut data = store.load()?;
        data.last_root = Some(root.clone());
        let tags = BTreeSet::from([Tag::Developing, Tag::OnHold]);
        assert!(data.set_annotation(&project, "Demo API".into(), tags.clone(), " 1.2.0 "));
        assert!(!data.set_annotation(&project, "Demo API".into(), tags.clone(), "1.2.0"));
        assert!(data.add_todo(&project, "Write docs"));
        let task_id = data.annotation(&project).unwrap().todos()[0].id;
        assert!(data.set_todo_completed(&project, task_id, true));
        let annotation = data.annotation(&project).unwrap().clone();
        assert_eq!(annotation.version, "1.2.0");
        assert_eq!(annotation.status_history().len(), 1);
        assert!(annotation.status_history()[0].previous.is_empty());
        assert_eq!(annotation.status_history()[0].current, tags);
        let other_project = root.join("no-notes");
        assert!(data.set_favorite(&project, true));
        assert!(!data.set_favorite(&project, true));
        assert!(data.set_favorite(&other_project, true));
        let report = Arc::new(ScanReport {
            root: root.clone(),
            projects: vec![],
            skipped_entries: 0,
            visited_directories: 1,
            elapsed_ms: 2,
        });
        data.record_scan(report.clone());
        store.save(&data)?;
        let mut loaded = store.load()?;
        assert_eq!(loaded.last_root, Some(root));
        assert_eq!(loaded.annotation(&project), Some(&annotation));
        assert_eq!(loaded.snapshot(), Some(report));
        assert!(loaded.is_favorite(&project));
        assert!(loaded.is_favorite(&other_project));
        assert!(loaded.annotation(&other_project).is_none());
        loaded.last_root = Some(temp.path().join("different-workspace"));
        assert!(loaded.snapshot().is_none());
        assert!(loaded.set_favorite(&project, false));
        assert!(!loaded.set_favorite(&project, false));
        store.save(&loaded)?;
        let loaded = store.load()?;
        assert!(!loaded.is_favorite(&project));
        assert!(loaded.is_favorite(&other_project));
        assert_eq!(loaded.annotation(&project), Some(&annotation));
        let mut cleared = loaded;
        assert!(cleared.set_annotation(&project, String::new(), BTreeSet::new(), ""));
        store.save(&cleared)?;
        let cleared = store.load()?;
        let entry = cleared.annotation(&project).unwrap();
        assert!(entry.version.is_empty());
        assert!(entry.tags.is_empty());
        assert_eq!(entry.status_history().len(), 2);
        assert_eq!(entry.status_history()[1].previous, tags);
        assert!(entry.status_history()[1].current.is_empty());
        assert_eq!(entry.todos(), annotation.todos());
        assert!(cleared.is_favorite(&other_project));
        assert!(!project.exists() && !other_project.exists());
        Ok(())
    }

    #[test]
    fn loads_version_one_data_without_favorites() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store {
            path: temp.path().join("dashboard.json"),
        };
        fs::write(
            store.path(),
            r#"{"schema_version":1,"annotations":{"/project":{"description":"Existing note","tags":["planned"]}}}"#,
        )?;
        let mut data = store.load()?;
        let project = Path::new("/project");
        assert!(!data.is_favorite(project));
        let annotation = data.annotation(project).unwrap();
        assert_eq!(annotation.description, "Existing note");
        assert_eq!(annotation.tags, BTreeSet::from([Tag::Planned]));
        assert!(annotation.version.is_empty());
        assert!(annotation.status_history().is_empty());
        assert!(annotation.todos().is_empty());
        assert!(data.set_annotation(
            project,
            "Edited note".into(),
            BTreeSet::from([Tag::Planned]),
            "v1"
        ));
        assert!(
            data.annotation(project)
                .unwrap()
                .status_history()
                .is_empty()
        );
        assert!(data.set_annotation(
            project,
            "Edited note".into(),
            BTreeSet::from([Tag::Developing]),
            "v1"
        ));
        let event = &data.annotation(project).unwrap().status_history()[0];
        assert_eq!(event.previous, BTreeSet::from([Tag::Planned]));
        assert_eq!(event.current, BTreeSet::from([Tag::Developing]));
        store.save(&data)?;
        assert_eq!(store.load()?.schema_version, SCHEMA_VERSION);
        Ok(())
    }

    #[test]
    fn manages_todos_by_project_without_creating_status_events() {
        let first = Path::new("/first");
        let second = Path::new("/second");
        let mut library = Library::default();
        assert!(!library.add_todo(first, " \t "));
        assert!(library.annotation(first).is_none());
        assert!(library.add_todo(first, "  Ship it  "));
        assert!(library.add_todo(first, "Ship it"));
        assert!(library.add_todo(second, "Another project"));
        let tasks = library.annotation(first).unwrap().todos();
        let (a, b) = (tasks[0].id, tasks[1].id);
        assert_ne!(a, b);
        assert_eq!(tasks[0].title, "Ship it");
        assert!(!library.set_todo_completed(first, a, false));
        assert!(library.set_todo_completed(first, a, true));
        assert!(!library.annotation(second).unwrap().todos()[0].completed);
        assert!(!library.remove_todo(second, b));
        assert!(library.remove_todo(first, b));
        assert!(library.set_todo_completed(first, a, false));
        assert!(!library.annotation(first).unwrap().todos()[0].completed);
        assert!(
            library
                .annotation(first)
                .unwrap()
                .status_history()
                .is_empty()
        );
        assert!(library.remove_todo(first, a));
        assert!(library.annotation(first).is_none());
    }

    #[test]
    fn restores_committed_data_with_an_abandoned_staged_write() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store {
            path: temp.path().join("dashboard.json"),
        };
        let root = temp.path().join("workspace");
        let project = root.join("sample");
        let mut committed = Library::default();
        committed.set_favorite(&project, true);
        let report = Arc::new(ScanReport {
            root: root.clone(),
            projects: vec![],
            skipped_entries: 0,
            visited_directories: 1,
            elapsed_ms: 2,
        });
        committed.record_scan(report.clone());
        store.save(&committed)?;

        let mut pending = committed;
        pending.set_favorite(&project, false);
        pending.last_root = Some(temp.path().join("other-workspace"));
        // Abrupt termination skips both persist and the temporary file's destructor.
        let (_, orphan) = store.stage(&pending)?.keep()?;
        let restored = store.load()?;
        assert_eq!(restored.last_root, Some(root));
        assert_eq!(restored.snapshot(), Some(report));
        assert!(restored.is_favorite(&project));
        assert!(orphan.exists());
        Ok(())
    }

    #[test]
    fn reports_invalid_or_unsupported_data_without_rewriting_it() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store {
            path: temp.path().join("dashboard.json"),
        };
        for content in ["{ not valid JSON", "{\"schema_version\":42}"] {
            fs::write(store.path(), content)?;
            assert!(store.load().is_err());
            assert_eq!(fs::read_to_string(store.path())?, content);
        }
        Ok(())
    }

    #[test]
    fn project_overrides_round_trip_validate_and_reset() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store {
            path: dir.path().join("dashboard.json"),
        };
        let project = dir.path().join("app");
        let moved = dir.path().join("app-renamed");
        let mut library = Library::default();

        // Setting path equal to detected path is a no-op / clears override.
        assert!(!library.set_custom_path(&project, &project.to_string_lossy()));
        assert!(library.annotation(&project).is_none());

        // Reject invalid kind override.
        assert!(!library.set_kind_override(&project, "not_a_real_kind"));
        assert!(
            library
                .set_project_details(
                    &project,
                    "My App",
                    &moved.to_string_lossy(),
                    "not_a_real_kind"
                )
                .is_err()
        );
        assert!(library.annotation(&project).is_none());

        // Truncate overly long custom paths.
        let long_path = "a".repeat(PATH_LIMIT + 50);
        assert!(library.set_custom_path(&project, &format!("  {long_path}  ")));
        assert_eq!(
            library
                .annotation(&project)
                .unwrap()
                .custom_path
                .chars()
                .count(),
            PATH_LIMIT
        );

        // Atomic update sets display name, custom path, and kind override.
        assert!(library.set_project_details(
            &project,
            "  Custom App  ",
            &format!("  {}  ", moved.to_string_lossy()),
            ProjectKind::Backend.key(),
        )?);
        assert!(!library.set_project_details(
            &project,
            "Custom App",
            &moved.to_string_lossy(),
            ProjectKind::Backend.key(),
        )?);

        store.save(&library)?;
        let mut loaded = store.load()?;
        let entry = loaded.annotation(&project).unwrap();
        assert_eq!(entry.display_name, "Custom App");
        assert_eq!(entry.custom_path, moved.to_string_lossy());
        assert_eq!(entry.kind_override, ProjectKind::Backend.key());

        // Reset clears only path and kind overrides, keeping display name.
        assert!(loaded.reset_project_overrides(&project));
        assert!(!loaded.reset_project_overrides(&project));
        let entry = loaded.annotation(&project).unwrap();
        assert_eq!(entry.display_name, "Custom App");
        assert!(entry.custom_path.is_empty());
        assert!(entry.kind_override.is_empty());

        // Clearing remaining field removes annotation.
        assert!(loaded.set_display_name(&project, ""));
        assert!(loaded.annotation(&project).is_none());
        Ok(())
    }

    #[test]
    fn rescan_keeps_override_for_existing_project_and_migrates_moved_project() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("workspace");
        let existing = root.join("existing");
        let existing_target = root.join("existing-alias");
        let old_path = root.join("old-name");
        let new_path = root.join("new-name");
        let dup_old_a = root.join("dup-a");
        let dup_old_b = root.join("dup-b");
        let dup_target = root.join("dup-target");
        let only_path = root.join("only-path-old");
        let only_path_new = root.join("only-path-new");

        let make_project = |path: PathBuf| -> crate::scanner::Project {
            serde_json::from_value(serde_json::json!({
                "path": path,
                "roles": ["backend"],
                "stack": [],
                "components": [],
                "repository": null,
            }))
            .unwrap()
        };

        let mut library = Library::default();
        library.set_folders(vec![root.clone()]);

        // Existing project still detected: override MUST stay attached.
        assert!(library.set_custom_path(&existing, &existing_target.to_string_lossy()));
        assert!(library.set_kind_override(&existing, ProjectKind::Cli.key()));

        // Moved project no longer detected: migrate annotation (clearing custom_path), favorite, scratchpad.
        assert!(library.set_custom_path(&old_path, &new_path.to_string_lossy()));
        assert!(library.set_kind_override(&old_path, ProjectKind::Frontend.key()));
        assert!(library.set_display_name(&old_path, "Renamed Project"));
        assert!(library.set_notes(&old_path, "Important notes".into()));
        assert!(library.set_custom_tag(&old_path, "core", true));
        assert!(library.add_todo(&old_path, "Verify migration"));
        assert!(library.set_favorite(&old_path, true));
        assert!(library.set_scratchpad(&old_path, "# Draft".into()));

        // Moved project with only custom_path: clears cleanly without leaving empty annotation.
        assert!(library.set_custom_path(&only_path, &only_path_new.to_string_lossy()));

        // Two old entries claiming the same new path: only first migrates.
        assert!(library.set_custom_path(&dup_old_a, &dup_target.to_string_lossy()));
        assert!(library.set_display_name(&dup_old_a, "Winner"));
        assert!(library.set_custom_path(&dup_old_b, &dup_target.to_string_lossy()));
        assert!(library.set_display_name(&dup_old_b, "Loser"));

        let report = Arc::new(ScanReport {
            root,
            projects: vec![
                make_project(existing.clone()),
                make_project(new_path.clone()),
                make_project(dup_target.clone()),
                make_project(only_path_new.clone()),
            ],
            visited_directories: 1,
            skipped_entries: 0,
            elapsed_ms: 5,
        });
        library.record_workspace_scan(report);

        // Existing project retains both overrides.
        let existing_entry = library.annotation(&existing).unwrap();
        assert_eq!(
            existing_entry.custom_path,
            existing_target.to_string_lossy()
        );
        assert_eq!(existing_entry.kind_override, ProjectKind::Cli.key());

        // Moved project migrated cleanly.
        assert!(library.annotation(&old_path).is_none());
        let migrated = library.annotation(&new_path).unwrap();
        assert!(migrated.custom_path.is_empty());
        assert_eq!(migrated.kind_override, ProjectKind::Frontend.key());
        assert_eq!(migrated.display_name, "Renamed Project");
        assert_eq!(migrated.notes, "Important notes");
        assert!(migrated.custom_tags.contains("core"));
        assert_eq!(migrated.todos().len(), 1);
        assert!(!library.is_favorite(&old_path));
        assert!(library.is_favorite(&new_path));
        assert_eq!(library.scratchpad(&old_path), "");
        assert_eq!(library.scratchpad(&new_path), "# Draft");

        // Only-path entry dropped cleanly rather than leaving an empty annotation.
        assert!(library.annotation(&only_path).is_none());
        assert!(library.annotation(&only_path_new).is_none());

        // Duplicate claimant: first migrated, second left intact.
        assert_eq!(
            library.annotation(&dup_target).unwrap().display_name,
            "Winner"
        );
        assert_eq!(
            library.annotation(&dup_old_b).unwrap().display_name,
            "Loser"
        );
        Ok(())
    }

    #[test]
    fn load_prunes_stale_recovery_idea_ids_without_rewriting_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store {
            path: dir.path().join("dashboard.json"),
        };
        let raw = serde_json::json!({
            "schema_version": 4,
            "ideas": {
                "next_id": 5,
                "entries": [{
                    "id": 2,
                    "created_at": "2026-01-01T00:00:00Z",
                    "updated_at": "2026-01-01T00:00:00Z",
                    "title": "Keep me",
                    "markdown": "",
                    "status": "raw",
                    "tags": [],
                    "project_id": null
                }]
            },
            "recovery": {
                "scratchpads": { "/p": "draft" },
                "ideas": {
                    "new": { "title": "New", "markdown": "", "status": "raw", "tags_text": "", "project_id": null },
                    "2": { "title": "Valid", "markdown": "", "status": "raw", "tags_text": "", "project_id": null },
                    "99": { "title": "Stale", "markdown": "", "status": "raw", "tags_text": "", "project_id": null }
                }
            }
        });
        let raw_text = serde_json::to_string_pretty(&raw)?;
        fs::write(store.path(), &raw_text)?;

        let library = store.load()?;
        let recovery = serde_json::to_value(library.recovery())?;
        let ideas_map = recovery["ideas"].as_object().unwrap();
        assert!(ideas_map.contains_key("new"));
        assert!(ideas_map.contains_key("2"));
        assert!(!ideas_map.contains_key("99"));
        assert_eq!(library.recovery().draft_count(), 3);
        // Must not rewrite the file on load.
        assert_eq!(fs::read_to_string(store.path())?, raw_text);
        Ok(())
    }
}
