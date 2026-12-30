use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Instant,
};

use anyhow::{Context, Result};
use project_analyser::{
    scanner::{self, Project, ProjectKind, ScanControl, ScanReport},
    storage::{IDEA_TITLE_LIMIT, Library, MARKDOWN_LIMIT, Store, path_key},
};
use serde_json::{Value, json};

pub fn contains(roots: &[PathBuf], path: &Path) -> bool {
    roots.iter().any(|root| path.starts_with(root))
}

pub(super) fn project<T>(
    library: &Library,
    id: &str,
    with_project: impl FnOnce(&Project) -> T,
) -> Option<T> {
    let snapshot = library.snapshot()?;
    snapshot
        .projects
        .iter()
        .find(|project| {
            project
                .path
                .to_str()
                .map_or_else(|| path_key(&project.path) == id, |path| path == id)
                && contains(library.folders(), &project.path)
        })
        .map(with_project)
}

pub fn scan(
    folders: &[PathBuf],
    controls: &[ScanControl],
    progress: impl Fn(usize),
) -> Result<Option<ScanReport>> {
    let start = Instant::now();
    let mut result = ScanReport {
        root: folders.first().context("No scan folders")?.clone(),
        projects: vec![],
        visited_directories: 0,
        skipped_entries: 0,
        elapsed_ms: 0,
    };
    let mut projects = BTreeMap::new();
    for (i, (folder, control)) in folders.iter().zip(controls).enumerate() {
        // An overlapping selection is covered by its parent. This also handles older saved data.
        if !folders
            .iter()
            .any(|other| other != folder && folder.starts_with(other))
        {
            let Some(report) = scanner::scan(folder, control)? else {
                return Ok(None);
            };
            result.visited_directories += report.visited_directories;
            result.skipped_entries += report.skipped_entries;
            projects.extend(report.projects.into_iter().map(|p| (p.path.clone(), p)));
        }
        progress(i + 1);
    }
    if controls.iter().any(ScanControl::is_cancelled) {
        return Ok(None);
    }
    result.projects = projects.into_values().collect();
    result.elapsed_ms = start.elapsed().as_millis().min(u64::MAX as u128) as u64;
    Ok(Some(result))
}

fn project_view(project: &Project, library: &Library) -> Value {
    let path = &project.path;
    let annotation = library.annotation(path);
    let detected_name = project.name();
    let display_name = annotation
        .map(|a| a.display_name.as_str())
        .unwrap_or_default();
    let name = if display_name.is_empty() {
        detected_name.as_ref()
    } else {
        display_name
    };
    let detected_kind = project.classification();
    let kind_override = annotation
        .map(|a| a.kind_override.as_str())
        .unwrap_or_default();
    let kind = ProjectKind::ALL
        .iter()
        .copied()
        .find(|candidate| candidate.key() == kind_override)
        .unwrap_or(detected_kind);
    let detected_path = project.path.to_string_lossy();
    let custom_path = annotation
        .map(|a| a.custom_path.as_str())
        .unwrap_or_default();
    let effective_path = if custom_path.is_empty() {
        detected_path.as_ref()
    } else {
        custom_path
    };
    let edited = !custom_path.is_empty() || !kind_override.is_empty();
    let mobile = matches!(
        kind,
        ProjectKind::Android | ProjectKind::Ios | ProjectKind::AndroidAndIos | ProjectKind::Mobile
    );
    json!({
        "id": path_key(path), "name": name, "detected_name": detected_name,
        "display_name": display_name,
        "path": effective_path, "detected_path": detected_path, "custom_path": custom_path,
        "kind": kind.key(), "detected_kind": detected_kind.key(), "kind_override": kind_override,
        "edited": edited,
        "stack": project.stack,
        "android": project.is_android(), "ios": project.is_ios(),
        "groovy": !mobile && project.is_gradle_groovy(),
        "kotlin": !mobile && project.is_gradle_kotlin(),
        "repository": project.repository, "starred": library.is_favorite(path),
        "summary": annotation.map(|a| a.description.as_str()).unwrap_or_default(),
        "notes": annotation.map(|a| a.notes.as_str()).unwrap_or_default(),
        "has_scratchpad": !library.scratchpad(path).is_empty(),
        "tags": annotation.map(|a| &a.custom_tags),
        "statuses": annotation.map(|a| &a.tags),
        "versions": annotation.map(|a| a.versions().collect::<Vec<_>>()),
        "todos": annotation.map(|a| a.todos()),
        "history": annotation.map(|a| a.status_history()),
        "components": project.components.iter().map(|part| json!({
            "path": part.path.to_string_lossy(), "stack": part.stack, "signals": part.signals,
        })).collect::<Vec<_>>(),
    })
}

pub fn state(
    library: &Library,
    store: Option<&Store>,
    loading: bool,
    progress: Option<(usize, bool)>,
    notice: Option<&str>,
    storage_error: Option<&str>,
) -> Value {
    let snapshot = library.snapshot();
    let folders = library.folders();
    let projects = snapshot
        .iter()
        .flat_map(|report| &report.projects)
        .filter(|p| contains(folders, &p.path))
        .map(|p| project_view(p, library))
        .collect::<Vec<_>>();
    let history = library
        .scan_history()
        .iter()
        .map(|entry| {
            json!({
                "at": entry.at, "projects": entry.projects, "elapsed_ms": entry.elapsed_ms,
                "folders": entry.folders.len(),
            })
        })
        .collect::<Vec<_>>();
    let ideas = library
        .ideas()
        .iter()
        .map(|idea| {
            json!({
                "id": idea.id, "title": idea.draft.title, "status": idea.draft.status,
                "tags": idea.draft.tags, "project_id": idea.draft.project_id,
                "updated_at": idea.updated_at,
                "excerpt": idea.draft.markdown.trim_start().chars().take(140).collect::<String>(),
            })
        })
        .collect::<Vec<_>>();
    json!({
        "ideas": ideas, "markdown_limit": MARKDOWN_LIMIT, "idea_title_limit": IDEA_TITLE_LIMIT,
        "projects": projects, "history": history, "loading": loading,
        "project_types": ProjectKind::ALL.iter().map(|kind| json!({
            "key": kind.key(), "label": kind.label(), "group": kind.group(),
        })).collect::<Vec<_>>(),
        "editable": store.is_some(), "data_path": store.map(|s| s.path().to_string_lossy()),
        "cached": snapshot.is_some() && !folders.is_empty(),
        "last_report": snapshot.as_ref().map(|report| json!({
            "visited": report.visited_directories, "skipped": report.skipped_entries, "elapsed_ms": report.elapsed_ms,
        })),
        "progress": progress.map(|(done, cancelled)| json!({"done": done, "total": folders.len(), "cancelled": cancelled})),
        "notice": notice, "storage_error": storage_error,
        "home": directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_string_lossy().into_owned()),
        "windows": cfg!(windows),
        "folders": folders.iter().map(|folder| json!({
            "id": path_key(folder), "path": folder.to_string_lossy(),
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_cached_with_older_evidence_use_the_same_type_catalog() -> Result<()> {
        let project: Project = serde_json::from_value(json!({
            "path": "workspace/cached", "roles": ["backend"],
            "stack": ["Gradle", "Gradle (Kotlin DSL)", "Spring Boot"],
            "components": [], "repository": null,
        }))?;
        let mut library = Library::default();
        let root = PathBuf::from("workspace");
        library.set_folders(vec![root.clone()]);
        library.record_workspace_scan(std::sync::Arc::new(ScanReport {
            root,
            projects: vec![project],
            visited_directories: 1,
            skipped_entries: 0,
            elapsed_ms: 1,
        }));
        let state = state(&library, None, false, None, None, None);
        let catalog = state["project_types"].as_array().unwrap();
        let keys: std::collections::BTreeSet<_> = catalog
            .iter()
            .map(|entry| entry["key"].as_str().unwrap())
            .collect();
        let labels: std::collections::BTreeSet<_> = catalog
            .iter()
            .map(|entry| entry["label"].as_str().unwrap())
            .collect();
        assert_eq!(keys.len(), ProjectKind::ALL.len());
        assert_eq!(labels.len(), ProjectKind::ALL.len());
        let cached = &state["projects"][0];
        assert_eq!(cached["kind"], ProjectKind::Backend.key());
        assert_eq!(cached["detected_kind"], ProjectKind::Backend.key());
        assert_eq!(cached["kind_override"], "");
        assert_eq!(cached["path"], "workspace/cached");
        assert_eq!(cached["detected_path"], "workspace/cached");
        assert_eq!(cached["custom_path"], "");
        assert_eq!(cached["edited"], false);
        assert_eq!(cached["groovy"], true);
        assert_eq!(cached["kotlin"], true);
        assert!(catalog.iter().any(|entry| entry["key"] == cached["kind"]
            && entry["label"] == ProjectKind::Backend.label()));
        Ok(())
    }

    #[test]
    fn project_view_exposes_overrides_and_uses_effective_kind_for_mobile_flag() -> Result<()> {
        let project: Project = serde_json::from_value(json!({
            "path": "workspace/tool", "roles": ["backend"],
            "stack": ["Gradle", "Gradle (Kotlin DSL)"],
            "components": [], "repository": null,
        }))?;
        let mut library = Library::default();
        let root = PathBuf::from("workspace");
        let project_path = project.path.clone();
        library.set_folders(vec![root.clone()]);
        library.record_workspace_scan(std::sync::Arc::new(ScanReport {
            root,
            projects: vec![project],
            visited_directories: 1,
            skipped_entries: 0,
            elapsed_ms: 1,
        }));
        library.set_project_details(
            &project_path,
            "Mobile Tool",
            "workspace/tool-moved",
            ProjectKind::Android.key(),
        )?;
        let state = state(&library, None, false, None, None, None);
        let view = &state["projects"][0];
        assert_eq!(view["name"], "Mobile Tool");
        assert_eq!(view["path"], "workspace/tool-moved");
        assert_eq!(view["detected_path"], "workspace/tool");
        assert_eq!(view["custom_path"], "workspace/tool-moved");
        assert_eq!(view["kind"], ProjectKind::Android.key());
        assert_eq!(view["detected_kind"], ProjectKind::Backend.key());
        assert_eq!(view["kind_override"], ProjectKind::Android.key());
        assert_eq!(view["edited"], true);
        assert_eq!(view["groovy"], false);
        assert_eq!(view["kotlin"], false);
        Ok(())
    }

    #[test]
    fn combines_scan_folders_and_cancels_without_publishing_partial_results() -> Result<()> {
        let temp = tempfile::tempdir()?;
        // Match the folder picker: scanner results use canonical paths, but temp paths can be aliases.
        let roots = ["frontend", "backend"]
            .into_iter()
            .map(|name| {
                let root = temp.path().join(name);
                std::fs::create_dir(&root)?;
                dunce::canonicalize(root)
            })
            .collect::<std::io::Result<Vec<_>>>()?;
        std::fs::write(
            roots[0].join("package.json"),
            r#"{"dependencies":{"react":"19"}}"#,
        )?;
        std::fs::write(roots[1].join("build.gradle.kts"), "plugins { java }")?;
        let mut library = Library::default();
        library.set_folders(roots[..1].to_vec());
        let initial = scan(library.folders(), &[ScanControl::default()], |_| {})?.unwrap();
        library.record_workspace_scan(std::sync::Arc::new(initial));

        library.set_folders(roots.clone());
        let cached = state(&library, None, false, Some((0, false)), None, None);
        assert_eq!(cached["projects"].as_array().unwrap().len(), 1);
        assert_eq!(cached["progress"]["total"], 2);

        let controls = [ScanControl::default(), ScanControl::default()];
        let report = std::sync::Arc::new(scan(library.folders(), &controls, |_| {})?.unwrap());
        assert_eq!(report.projects.len(), 2);
        library.record_workspace_scan(std::sync::Arc::clone(&report));
        assert_eq!(
            state(&library, None, false, None, None, None)["projects"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            report.projects[0].classification(),
            ProjectKind::GradleKotlin
        );
        assert_eq!(report.projects[1].classification(), ProjectKind::Frontend);
        let controls = [ScanControl::default(), ScanControl::default()];
        assert!(
            scan(&roots, &controls, |done| if done == 1 {
                controls[1].cancel()
            })?
            .is_none()
        );
        Ok(())
    }
}
