mod board;
mod launch;
mod workspace;

use std::{
    borrow::Cow,
    collections::BTreeSet,
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use project_analyser::{
    scanner::{ProjectKind, ScanControl, ScanReport},
    storage::{DraftUpdate, Library, Store, Tag, path_key},
};
use serde::{Deserialize, Serialize};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    window::{Window, WindowBuilder},
};
use wry::{
    NewWindowResponse, WebView, WebViewBuilder,
    http::{Request, Response},
};

const URL: &str = "analyser://localhost/";
const WINDOWS_URL: &str = "http://analyser.localhost/";
const MAX_NOTIFICATIONS: usize = 12;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Command {
    Ready,
    Choose,
    Start,
    Cancel,
    DismissNotice,
    RemoveFolder {
        id: String,
    },
    Export {
        report: String,
    },
    RetrySave,
    OpenDataFolder,
    Open {
        id: String,
        target: launch::Action,
    },
    Board {
        request: board::Request,
    },
    Checkpoint {
        draft: DraftUpdate,
    },
    CloseFlushed,
    Edit {
        id: String,
        #[serde(flatten)]
        edit: Edit,
    },
}

#[derive(Deserialize)]
#[serde(tag = "field", rename_all = "snake_case")]
enum Edit {
    Star {
        value: bool,
    },
    DisplayName {
        value: String,
    },
    Path {
        value: String,
    },
    Kind {
        value: String,
    },
    ProjectDetails {
        display_name: String,
        path: String,
        kind: String,
    },
    ResetProjectOverrides,
    Summary {
        value: String,
    },
    Notes {
        value: String,
    },
    Status {
        value: BTreeSet<Tag>,
    },
    Tag {
        value: String,
        present: bool,
    },
    Version {
        value: String,
        present: bool,
    },
    AddTodo {
        value: String,
    },
    ToggleTodo {
        task: u64,
        value: bool,
    },
    RemoveTodo {
        task: u64,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
struct NoticeEvent {
    id: u64,
    level: &'static str,
    message: String,
}

enum Message {
    Command(Command),
    Loaded(Result<(Store, Library)>),
    Progress(usize),
    Scanned(Result<Option<ScanReport>>),
    Saved(Result<()>),
    Opened(Result<()>),
}

#[derive(Default)]
struct Dashboard {
    library: Library,
    store: Option<Store>,
    loading: bool,
    ready: bool,
    saving: bool,
    dirty: bool,
    closing: bool,
    close_deadline: Option<Instant>,
    active: Option<Arc<[ScanControl]>>,
    scanned_folders: usize,
    notice: Option<String>,
    next_notification_id: u64,
    notifications: Vec<NoticeEvent>,
    pending_save_notices: Vec<(&'static str, String)>,
    retry_save_pending: bool,
    storage_error: Option<String>,
}

impl Dashboard {
    fn finish_close(&mut self, proxy: &EventLoopProxy<Message>) {
        self.close_deadline = None;
        self.closing = true;
        if !self.saving && self.store.is_some() && self.storage_error.is_some() {
            self.save(proxy);
        }
    }

    fn notify(&mut self, level: &'static str, message: impl Into<String>) {
        self.next_notification_id += 1;
        let id = self.next_notification_id;
        self.notifications.push(NoticeEvent {
            id,
            level,
            message: message.into(),
        });
        if self.notifications.len() > MAX_NOTIFICATIONS {
            let overflow = self.notifications.len() - MAX_NOTIFICATIONS;
            self.notifications.drain(..overflow);
        }
    }

    fn set_folders(
        &mut self,
        folders: Vec<PathBuf>,
        proxy: &EventLoopProxy<Message>,
        clear_notice: bool,
    ) {
        self.library.set_folders(folders);
        if self.library.folders().is_empty() {
            self.library.scan_pending = false;
            self.save(proxy);
        } else {
            self.start_inner(proxy, clear_notice);
        }
    }

    fn choose(&mut self, window: &Window, proxy: &EventLoopProxy<Message>) {
        let dialog = rfd::FileDialog::new().set_title("Choose scan folders");
        #[cfg(not(target_os = "linux"))]
        let dialog = dialog.set_parent(window);
        #[cfg(target_os = "linux")]
        let _ = window; // RFD's GTK dialog does not use a raw window handle.
        if let Some(selected) = dialog.pick_folders() {
            let mut folders = self.library.folders().to_vec();
            let mut added = 0usize;
            let mut already_covered = 0usize;
            let mut errors = Vec::new();
            for path in selected {
                match dunce::canonicalize(&path) {
                    Ok(path) if !folders.iter().any(|root| path.starts_with(root)) => {
                        folders.retain(|root| !root.starts_with(&path));
                        folders.push(path);
                        added += 1;
                    }
                    Ok(_) => already_covered += 1,
                    Err(error) => {
                        errors.push(format!("Could not open {}: {error}", path.display()));
                    }
                }
            }
            if errors.is_empty() {
                self.notice = None;
            } else {
                for error in &errors {
                    self.notify("error", error.clone());
                }
                self.notice = Some(errors.join(" · "));
            }
            if folders != self.library.folders() {
                if added > 0 {
                    self.notify(
                        "success",
                        format!(
                            "Added {added} scan {}.",
                            if added == 1 { "folder" } else { "folders" }
                        ),
                    );
                }
                self.set_folders(folders, proxy, errors.is_empty());
            } else if already_covered > 0 && errors.is_empty() {
                self.notify(
                    "info",
                    if already_covered == 1 {
                        "Selected folder is already covered."
                    } else {
                        "Selected folders are already covered."
                    },
                );
            }
        }
    }

    fn start(&mut self, proxy: &EventLoopProxy<Message>) {
        self.start_inner(proxy, true);
    }

    fn start_inner(&mut self, proxy: &EventLoopProxy<Message>, clear_notice: bool) {
        let folders = self.library.folders().to_vec();
        if self.active.is_some() || folders.is_empty() {
            return;
        }
        if clear_notice {
            self.notice = None;
        }
        self.scanned_folders = 0;
        self.library.scan_pending = true;
        self.notify("info", "Scan started.");
        self.save(proxy);
        let controls: Arc<[ScanControl]> =
            (0..folders.len()).map(|_| ScanControl::default()).collect();
        self.active = Some(Arc::clone(&controls));
        let proxy = proxy.clone();
        thread::spawn(move || {
            let result = workspace::scan(&folders, &controls, |done| {
                let _ = proxy.send_event(Message::Progress(done));
            });
            let _ = proxy.send_event(Message::Scanned(result));
        });
    }

    fn cancel(&self) {
        if let Some(active) = &self.active {
            for control in active.iter() {
                control.cancel();
            }
        }
    }

    fn save(&mut self, proxy: &EventLoopProxy<Message>) {
        let Some(store) = self.store.clone() else {
            return;
        };
        self.dirty = true;
        if self.saving {
            return;
        }
        self.dirty = false;
        self.saving = true;
        let library = self.library.clone();
        let proxy = proxy.clone();
        thread::spawn(move || {
            let _ = proxy.send_event(Message::Saved(store.save(&library)));
        });
    }

    fn edit(&mut self, id: &str, edit: Edit, proxy: &EventLoopProxy<Message>) {
        if self.store.is_none() {
            return;
        }
        if let Some(message) = self.apply_edit(id, edit) {
            self.pending_save_notices
                .push(("success", message.to_owned()));
            self.save(proxy);
        }
    }

    fn apply_edit(&mut self, id: &str, edit: Edit) -> Option<&'static str> {
        let path = workspace::project(&self.library, id, |project| project.path.clone())?;
        let library = &mut self.library;
        let (changed, message) = match edit {
            Edit::Star { value } => (
                library.set_favorite(&path, value),
                if value {
                    "Project starred."
                } else {
                    "Project unstarred."
                },
            ),
            Edit::DisplayName { value } => (
                library.set_display_name(&path, &value),
                "Display name updated.",
            ),
            Edit::Path { value } => (
                library.set_custom_path(&path, &value),
                "Project path updated.",
            ),
            Edit::Kind { value } => {
                let trimmed = value.trim();
                if !trimmed.is_empty() && !ProjectKind::ALL.iter().any(|kind| kind.key() == trimmed)
                {
                    let message = "Unknown project type.".to_owned();
                    self.notice = Some(message.clone());
                    self.notify("error", message);
                    return None;
                }
                (
                    library.set_kind_override(&path, trimmed),
                    "Project type updated.",
                )
            }
            Edit::ProjectDetails {
                display_name,
                path: custom_path,
                kind,
            } => match library.set_project_details(&path, &display_name, &custom_path, &kind) {
                Ok(changed) => (changed, "Project updated."),
                Err(error) => {
                    let message = error.to_string();
                    self.notice = Some(message.clone());
                    self.notify("error", message);
                    return None;
                }
            },
            Edit::ResetProjectOverrides => (
                library.reset_project_overrides(&path),
                "Project reset to detected values.",
            ),
            Edit::Notes { value } => (
                library.set_notes(&path, value.chars().take(8_000).collect()),
                "Notes saved.",
            ),
            Edit::Tag { value, present } => (
                library.set_custom_tag(&path, &value, present),
                if present {
                    "Tag added."
                } else {
                    "Tag removed."
                },
            ),
            Edit::Version { value, present } => (
                library.set_version_label(&path, &value, present),
                if present {
                    "Version added."
                } else {
                    "Version removed."
                },
            ),
            Edit::AddTodo { value } => (library.add_todo(&path, &value), "Task added."),
            Edit::ToggleTodo { task, value } => (
                library.set_todo_completed(&path, task, value),
                if value {
                    "Task completed."
                } else {
                    "Task reopened."
                },
            ),
            Edit::RemoveTodo { task } => (library.remove_todo(&path, task), "Task removed."),
            Edit::Summary { .. } | Edit::Status { .. } => {
                let existing = library.annotation(&path).cloned().unwrap_or_default();
                let (description, tags, message) = match edit {
                    Edit::Summary { value } => (
                        value.chars().take(8_000).collect(),
                        existing.tags,
                        "Summary saved.",
                    ),
                    Edit::Status { value } => (existing.description, value, "Status updated."),
                    _ => unreachable!(),
                };
                (
                    library.set_annotation(&path, description, tags, &existing.version),
                    message,
                )
            }
        };
        changed.then_some(message)
    }

    fn export(&mut self, window: &Window, report: String) {
        let dialog = rfd::FileDialog::new()
            .set_title("Export workspace statistics")
            .set_file_name("project-analyser-statistics.json")
            .add_filter("JSON", &["json"]);
        #[cfg(not(target_os = "linux"))]
        let dialog = dialog.set_parent(window);
        #[cfg(target_os = "linux")]
        let _ = window;
        if let Some(path) = dialog.save_file() {
            let save = || -> Result<()> {
                use std::io::Write as _;
                let mut file = tempfile::NamedTempFile::new_in(
                    path.parent().context("Missing export directory")?,
                )?;
                file.write_all(report.as_bytes())?;
                file.persist(&path)?;
                Ok(())
            };
            match save() {
                Ok(()) => {
                    self.notice = None;
                    self.notify("success", "Statistics exported.");
                }
                Err(error) => {
                    let message = format!("Could not export statistics: {error:#}");
                    self.notice = Some(message.clone());
                    self.notify("error", message);
                }
            }
        }
    }

    fn apply_loaded(&mut self, result: Result<(Store, Library)>) -> bool {
        self.loading = false;
        match result {
            Ok((store, library)) => {
                let drafts = library.recovery().draft_count();
                self.store = Some(store);
                self.library = library;
                if drafts > 0 {
                    self.notify(
                        "info",
                        format!(
                            "Recovered {drafts} unsaved {}.",
                            if drafts == 1 { "draft" } else { "drafts" }
                        ),
                    );
                }
                true
            }
            Err(error) => {
                let message = format!("Local data is read-only for this session: {error:#}");
                self.storage_error = Some(message.clone());
                self.notify("error", message);
                false
            }
        }
    }

    fn apply_scanned(&mut self, result: Result<Option<ScanReport>>) {
        let cancelled = self
            .active
            .take()
            .is_some_and(|controls| controls.iter().any(ScanControl::is_cancelled));
        self.library.scan_pending = false;
        match result {
            Ok(Some(report)) if !cancelled => {
                let count = report.projects.len();
                self.library.record_workspace_scan(Arc::new(report));
                self.notify(
                    "success",
                    format!(
                        "Scan complete · {count} {} found.",
                        if count == 1 { "project" } else { "projects" }
                    ),
                );
            }
            Err(error) if !cancelled => {
                let message = format!("Scan failed · {error:#}");
                self.notice = Some(message.clone());
                self.notify("error", message);
            }
            _ => self.notify("info", "Scan cancelled."),
        }
    }

    fn apply_saved(&mut self, result: Result<()>) -> bool {
        self.saving = false;
        match result {
            Ok(()) => {
                self.storage_error = None;
                if self.dirty {
                    return true;
                }
                let pending = std::mem::take(&mut self.pending_save_notices);
                if pending.is_empty() {
                    if self.retry_save_pending {
                        self.notify("success", "Changes saved.");
                    }
                } else {
                    for (level, message) in pending {
                        self.notify(level, message);
                    }
                }
                self.retry_save_pending = false;
            }
            Err(error) => {
                self.pending_save_notices.clear();
                self.retry_save_pending = false;
                self.closing = false;
                let message = format!("Could not save dashboard data: {error:#}");
                self.storage_error = Some(message.clone());
                self.notify("error", message);
            }
        }
        false
    }

    fn update(
        &mut self,
        message: Message,
        window: &Window,
        proxy: &EventLoopProxy<Message>,
        started: Instant,
    ) {
        match message {
            Message::Command(Command::Ready) if !self.ready => {
                self.ready = true;
                self.loading = true;
                if std::env::var_os("PROJECT_ANALYSER_LOG_STARTUP").is_some() {
                    eprintln!("Dashboard ready: {} ms", started.elapsed().as_millis());
                }
                let proxy = proxy.clone();
                thread::spawn(move || {
                    let result =
                        Store::for_user().and_then(|store| Ok((store.clone(), store.load()?)));
                    let _ = proxy.send_event(Message::Loaded(result));
                });
            }
            Message::Command(_) if self.loading || self.closing => {}
            Message::Command(command) => match command {
                Command::Ready => {}
                Command::Choose if self.active.is_none() => self.choose(window, proxy),
                Command::Cancel => self.cancel(),
                Command::DismissNotice => self.notice = None,
                Command::RemoveFolder { id } if self.active.is_none() => {
                    let mut folders = self.library.folders().to_vec();
                    folders.retain(|folder| path_key(folder) != id);
                    if folders != self.library.folders() {
                        self.notify("info", "Scan folder removed.");
                        self.set_folders(folders, proxy, true);
                    }
                }
                Command::Start => {
                    if self.library.folders().is_empty() {
                        self.choose(window, proxy);
                    } else {
                        self.start(proxy);
                    }
                }
                Command::Export { report } => self.export(window, report),
                Command::RetrySave => {
                    self.retry_save_pending = true;
                    self.save(proxy);
                }
                Command::Open { id, target } => match target.resolve(&self.library, &id) {
                    Ok(target) => {
                        self.notice = None;
                        let proxy = proxy.clone();
                        thread::spawn(move || {
                            let _ = proxy.send_event(Message::Opened(target.open()));
                        });
                    }
                    Err(error) => {
                        let message = error.to_string();
                        self.notice = Some(message.clone());
                        self.notify("error", message);
                    }
                },
                Command::OpenDataFolder => {
                    self.notice = None;
                    let dir =
                        self.store.as_ref().map(Store::data_dir).unwrap_or_else(|| {
                            Store::for_user().and_then(|store| store.data_dir())
                        });
                    match dir {
                        Ok(dir) => {
                            let proxy = proxy.clone();
                            thread::spawn(move || {
                                let result = std::fs::create_dir_all(&dir)
                                    .with_context(|| {
                                        format!("Could not create app data folder {}.", dir.display())
                                    })
                                    .and_then(|()| {
                                        opener::open(&dir).context(
                                            "Could not open the app data folder in the file manager.",
                                        )
                                    });
                                let _ = proxy.send_event(Message::Opened(result));
                            });
                        }
                        Err(error) => {
                            let message = error.to_string();
                            self.notice = Some(message.clone());
                            self.notify("error", message);
                        }
                    }
                }
                Command::Edit { id, edit } => self.edit(&id, edit, proxy),
                _ => {}
            },
            Message::Loaded(result) => {
                if self.apply_loaded(result) {
                    self.start(proxy);
                }
            }
            Message::Progress(done) => self.scanned_folders = done,
            Message::Scanned(result) => {
                self.apply_scanned(result);
                self.save(proxy);
            }
            Message::Opened(result) => {
                if let Err(error) = result {
                    let message = format!("{error:#}");
                    self.notice = Some(message.clone());
                    self.notify("error", message);
                }
            }
            Message::Saved(result) => {
                if self.apply_saved(result) {
                    self.save(proxy);
                }
            }
        }
    }

    fn publish(&self, view: &WebView) -> Result<()> {
        let mut state = workspace::state(
            &self.library,
            self.store.as_ref(),
            self.loading,
            self.active
                .as_ref()
                .map(|controls| (self.scanned_folders, controls[0].is_cancelled())),
            self.notice.as_deref(),
            self.storage_error.as_deref(),
        );
        state["saving"] = self.saving.into();
        state["notifications"] = serde_json::to_value(&self.notifications)?;
        state["version"] = env!("CARGO_PKG_VERSION").into();
        send_json(view, "receive", &state)
    }
}

fn send_json(view: &WebView, receiver: &str, value: &impl serde::Serialize) -> Result<()> {
    let json = serde_json::to_string(value)?;
    view.evaluate_script(&format!(
        "window.{receiver}(JSON.parse({}))",
        serde_json::to_string(&json)?
    ))?;
    Ok(())
}

fn asset(request: &Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let (status, mime, bytes): (u16, _, &[u8]) =
        match (request.method().as_str(), request.uri().path()) {
            ("GET", "/") => (
                200,
                "text/html; charset=utf-8",
                include_bytes!("web/index.html"),
            ),
            ("GET", "/logo.svg") => (
                200,
                "image/svg+xml",
                include_bytes!("../../assets/project-analyser.svg"),
            ),
            ("GET", "/mockup.css") => (
                200,
                "text/css; charset=utf-8",
                include_bytes!("web/mockup.css"),
            ),
            ("GET", "/layout.css") => (
                200,
                "text/css; charset=utf-8",
                include_bytes!("web/layout.css"),
            ),
            ("GET", "/catalog.js") => (
                200,
                "text/javascript; charset=utf-8",
                include_bytes!("web/catalog.js"),
            ),
            ("GET", "/ideas.js") => (
                200,
                "text/javascript; charset=utf-8",
                include_bytes!("web/ideas.js"),
            ),
            ("GET", "/ideas.css") => (
                200,
                "text/css; charset=utf-8",
                include_bytes!("web/ideas.css"),
            ),
            ("GET", "/app.js") => (
                200,
                "text/javascript; charset=utf-8",
                include_bytes!("web/app.js"),
            ),
            ("GET", "/statistics.js") => (
                200,
                "text/javascript; charset=utf-8",
                include_bytes!("web/statistics.js"),
            ),
            ("GET", "/inter.woff2") => (200, "font/woff2", include_bytes!("web/inter.woff2")),
            ("GET", "/jetbrains-mono.woff2") => (
                200,
                "font/woff2",
                include_bytes!("web/jetbrains-mono.woff2"),
            ),
            _ => (404, "text/plain", b"Not found"),
        };
    Response::builder()
        .status(status)
        .header("Content-Type", mime)
        .header("Access-Control-Allow-Origin", "*") // Embedded public assets only.
        .header("X-Content-Type-Options", "nosniff")
        .body(Cow::Borrowed(bytes))
        .expect("static headers")
}

fn dashboard_url(url: &str) -> bool {
    matches!(url, URL | WINDOWS_URL)
}

pub fn run() -> Result<()> {
    let started = Instant::now();
    let events = EventLoopBuilder::<Message>::with_user_event().build();
    let icon = Some(tao::window::Icon::from_rgba(
        include_bytes!("../../assets/project-analyser-32.rgba").to_vec(),
        32,
        32,
    )?);
    let window = WindowBuilder::new()
        .with_title(concat!("Project Analyzer · v", env!("CARGO_PKG_VERSION")))
        .with_window_icon(icon)
        .with_inner_size(LogicalSize::new(1440, 900))
        .with_min_inner_size(LogicalSize::new(800, 540))
        .build(&events)?;
    let proxy = events.create_proxy();
    let ipc = proxy.clone();
    // WebView2 still needs a user-data folder in InPrivate mode. By default it
    // lives under cache\WebView2 instead of next to the binary.
    #[cfg(target_os = "windows")]
    let mut context = {
        let path = Store::for_user()?.webview_data_dir();
        std::fs::create_dir_all(&path)
            .with_context(|| format!("Could not create WebView2 data folder {}", path.display()))?;
        wry::WebContext::new(Some(dunce::canonicalize(path)?))
    };
    #[cfg(target_os = "windows")]
    let builder = WebViewBuilder::new_with_web_context(&mut context);
    #[cfg(not(target_os = "windows"))]
    let builder = WebViewBuilder::new();
    let builder = builder
        .with_url(URL)
        .with_incognito(true)
        .with_background_color((8, 9, 10, 255))
        .with_custom_protocol("analyser".into(), |_, request| asset(&request))
        .with_navigation_handler(|url| dashboard_url(&url))
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_ipc_handler(move |request| {
            let uri = request.uri().to_string();
            if !dashboard_url(&uri) {
                eprintln!("Rejected IPC message from unexpected origin: {uri}");
                return;
            }
            let body = request.body();
            if body.len() > 2_000_000 {
                eprintln!("Rejected oversized IPC message ({} bytes)", body.len());
                return;
            }
            match serde_json::from_str::<Command>(body) {
                Ok(command) => {
                    let _ = ipc.send_event(Message::Command(command));
                }
                Err(error) => {
                    eprintln!("Rejected invalid IPC message: {error}");
                }
            }
        });
    #[cfg(target_os = "linux")]
    let view = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(
            window
                .default_vbox()
                .context("Missing GTK window container")?,
        )?
    };
    #[cfg(not(target_os = "linux"))]
    let view = builder.build(&window)?;

    let mut app = Dashboard::default();
    events.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if !app.closing && app.close_deadline.is_none() {
                    app.cancel();
                    if app.ready && view.evaluate_script("window.prepareClose()").is_ok() {
                        app.close_deadline = Some(Instant::now() + Duration::from_secs(2));
                    } else {
                        app.finish_close(&proxy);
                    }
                }
            }
            Event::UserEvent(Message::Command(Command::CloseFlushed))
                if app.close_deadline.is_some() =>
            {
                app.finish_close(&proxy);
            }
            Event::UserEvent(Message::Command(Command::Checkpoint { draft })) => {
                if !app.loading
                    && app.store.is_some()
                    && (!app.closing || app.saving)
                    && app.library.checkpoint(draft)
                {
                    app.save(&proxy);
                    if !app.closing
                        && let Err(error) = app.publish(&view)
                    {
                        eprintln!("Could not update dashboard: {error:#}");
                    }
                }
            }
            Event::UserEvent(Message::Command(Command::Board { request })) => {
                if app.ready && !app.loading && !app.closing {
                    let (reply, save_notice) = request.apply(&mut app.library, app.store.is_some());
                    let result = if let Some(notice) = save_notice {
                        app.pending_save_notices
                            .push(("success", notice.to_owned()));
                        app.save(&proxy);
                        app.publish(&view)
                    } else {
                        Ok(())
                    };
                    if let Err(error) = result.and(send_json(&view, "receiveBoard", &reply)) {
                        eprintln!("Could not update idea board: {error:#}");
                    }
                } else {
                    let message = if app.closing {
                        "Dashboard is closing."
                    } else {
                        "Dashboard is still loading."
                    };
                    let reply = board::Reply::error(request.token, message);
                    if let Err(error) = send_json(&view, "receiveBoard", &reply) {
                        eprintln!("Could not reply to idea board request: {error:#}");
                    }
                }
            }
            Event::UserEvent(message) => {
                let loaded = matches!(message, Message::Loaded(Ok(_)));
                app.update(message, &window, &proxy, started);
                let result = if loaded {
                    send_json(&view, "receiveRecovery", app.library.recovery())
                } else {
                    Ok(())
                };
                if !app.closing
                    && let Err(error) = result.and_then(|()| app.publish(&view))
                {
                    eprintln!("Could not update dashboard: {error:#}");
                }
            }
            _ => {}
        }
        if let Some(deadline) = app.close_deadline {
            if Instant::now() >= deadline {
                app.finish_close(&proxy);
            } else {
                *flow = ControlFlow::WaitUntil(deadline);
            }
        }
        if app.closing && !app.saving {
            *flow = ControlFlow::Exit;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_are_typed_and_assets_are_allowlisted() {
        let cmd = r#"{"action":"edit","id":"project","field":"status","value":["in_review"]}"#;
        assert!(matches!(
            serde_json::from_str(cmd),
            Ok(Command::Edit {
                edit: Edit::Status { .. },
                ..
            })
        ));
        let board =
            r##"{"action":"board","request":{"token":7,"op":"preview","markdown":"# Idea"}}"##;
        assert!(
            matches!(serde_json::from_str(board), Ok(Command::Board { request }) if request.token == 7)
        );
        assert!(matches!(
            serde_json::from_str(r#"{"action":"open","id":"project","target":"repository"}"#),
            Ok(Command::Open {
                target: launch::Action::Repository,
                ..
            })
        ));
        assert!(matches!(
            serde_json::from_str(r#"{"action":"open_data_folder"}"#),
            Ok(Command::OpenDataFolder)
        ));
        assert!(dashboard_url(URL));
        assert_eq!(
            asset(&Request::get("/dashboard.json").body(vec![]).unwrap()).status(),
            404
        );
    }

    #[test]
    fn deserializes_dismiss_and_project_override_commands() {
        assert!(matches!(
            serde_json::from_str(r#"{"action":"dismiss_notice"}"#),
            Ok(Command::DismissNotice)
        ));
        assert!(matches!(
            serde_json::from_str(r#"{"action":"edit","id":"p","field":"path","value":"/tmp/new"}"#),
            Ok(Command::Edit {
                edit: Edit::Path { .. },
                ..
            })
        ));
        assert!(matches!(
            serde_json::from_str(r#"{"action":"edit","id":"p","field":"kind","value":"backend"}"#),
            Ok(Command::Edit {
                edit: Edit::Kind { .. },
                ..
            })
        ));
        assert!(matches!(
            serde_json::from_str(
                r#"{"action":"edit","id":"p","field":"project_details","display_name":"A","path":"/tmp/a","kind":"cli"}"#
            ),
            Ok(Command::Edit {
                edit: Edit::ProjectDetails { .. },
                ..
            })
        ));
        assert!(matches!(
            serde_json::from_str(r#"{"action":"edit","id":"p","field":"reset_project_overrides"}"#),
            Ok(Command::Edit {
                edit: Edit::ResetProjectOverrides,
                ..
            })
        ));
    }

    #[test]
    fn notification_queue_caps_and_flushes_pending_save_notices() {
        let mut app = Dashboard::default();
        for i in 0..15 {
            app.notify("info", format!("note {i}"));
        }
        assert_eq!(app.notifications.len(), MAX_NOTIFICATIONS);
        assert_eq!(app.notifications.first().unwrap().message, "note 3");
        assert_eq!(app.notifications.last().unwrap().message, "note 14");

        app.pending_save_notices
            .push(("success", "Project updated.".into()));
        app.dirty = true;
        assert!(app.apply_saved(Ok(())));
        assert_eq!(app.pending_save_notices.len(), 1);
        assert_eq!(app.notifications.last().unwrap().message, "note 14");

        app.dirty = false;
        assert!(!app.apply_saved(Ok(())));
        assert!(app.pending_save_notices.is_empty());
        assert_eq!(
            app.notifications.last().unwrap().message,
            "Project updated."
        );
        assert_eq!(app.notifications.last().unwrap().level, "success");

        // RetrySave emits "Changes saved." when there are no queued save notices.
        app.retry_save_pending = true;
        assert!(!app.apply_saved(Ok(())));
        assert_eq!(app.notifications.last().unwrap().message, "Changes saved.");

        // Save error clears pending notices, cancels closing, sets storage_error, and notifies.
        app.pending_save_notices
            .push(("success", "Should be dropped.".into()));
        app.closing = true;
        assert!(!app.apply_saved(Err(anyhow::anyhow!("disk full"))));
        assert!(app.pending_save_notices.is_empty());
        assert!(!app.closing);
        assert!(app.storage_error.as_deref().unwrap().contains("disk full"));
        assert_eq!(app.notifications.last().unwrap().level, "error");
    }

    #[test]
    fn apply_edit_emits_specific_messages_and_rejects_unknown_kind() -> Result<()> {
        let root = PathBuf::from("workspace");
        let project: project_analyser::scanner::Project =
            serde_json::from_value(serde_json::json!({
                "path": root.join("app"),
                "roles": ["backend"],
                "stack": [],
                "components": [],
                "repository": null,
            }))?;
        let id = path_key(&project.path);
        let mut app = Dashboard::default();
        app.library.set_folders(vec![root.clone()]);
        app.library.record_workspace_scan(Arc::new(ScanReport {
            root,
            projects: vec![project],
            visited_directories: 1,
            skipped_entries: 0,
            elapsed_ms: 1,
        }));

        assert_eq!(
            app.apply_edit(&id, Edit::Star { value: true }),
            Some("Project starred.")
        );
        assert_eq!(
            app.apply_edit(&id, Edit::Star { value: false }),
            Some("Project unstarred.")
        );
        assert_eq!(
            app.apply_edit(
                &id,
                Edit::DisplayName {
                    value: "Alias".into(),
                },
            ),
            Some("Display name updated.")
        );
        assert_eq!(
            app.apply_edit(
                &id,
                Edit::Summary {
                    value: "Summary".into(),
                },
            ),
            Some("Summary saved.")
        );
        assert_eq!(
            app.apply_edit(
                &id,
                Edit::Notes {
                    value: "Notes".into(),
                },
            ),
            Some("Notes saved.")
        );
        assert_eq!(
            app.apply_edit(
                &id,
                Edit::Status {
                    value: BTreeSet::from([Tag::Developing]),
                },
            ),
            Some("Status updated.")
        );
        assert_eq!(
            app.apply_edit(
                &id,
                Edit::Tag {
                    value: "api".into(),
                    present: true,
                },
            ),
            Some("Tag added.")
        );
        assert_eq!(
            app.apply_edit(
                &id,
                Edit::Tag {
                    value: "api".into(),
                    present: false,
                },
            ),
            Some("Tag removed.")
        );
        assert_eq!(
            app.apply_edit(
                &id,
                Edit::Version {
                    value: "1.0".into(),
                    present: true,
                },
            ),
            Some("Version added.")
        );
        assert_eq!(
            app.apply_edit(
                &id,
                Edit::Version {
                    value: "1.0".into(),
                    present: false,
                },
            ),
            Some("Version removed.")
        );
        assert_eq!(
            app.apply_edit(
                &id,
                Edit::AddTodo {
                    value: "Ship".into(),
                },
            ),
            Some("Task added.")
        );
        let task = app
            .library
            .annotation(&PathBuf::from("workspace/app"))
            .unwrap()
            .todos()[0]
            .id;
        assert_eq!(
            app.apply_edit(&id, Edit::ToggleTodo { task, value: true }),
            Some("Task completed.")
        );
        assert_eq!(
            app.apply_edit(&id, Edit::ToggleTodo { task, value: false }),
            Some("Task reopened.")
        );
        assert_eq!(
            app.apply_edit(&id, Edit::RemoveTodo { task }),
            Some("Task removed.")
        );
        assert_eq!(
            app.apply_edit(
                &id,
                Edit::Path {
                    value: "workspace/moved".into(),
                },
            ),
            Some("Project path updated.")
        );
        assert_eq!(
            app.apply_edit(
                &id,
                Edit::Kind {
                    value: ProjectKind::Cli.key().into(),
                },
            ),
            Some("Project type updated.")
        );
        assert_eq!(
            app.apply_edit(
                &id,
                Edit::Kind {
                    value: "invalid".into(),
                },
            ),
            None
        );
        assert_eq!(app.notice.as_deref(), Some("Unknown project type."));
        assert_eq!(app.notifications.last().unwrap().level, "error");
        assert_eq!(
            app.apply_edit(
                &id,
                Edit::ProjectDetails {
                    display_name: "New".into(),
                    path: "workspace/new".into(),
                    kind: "invalid".into(),
                },
            ),
            None
        );
        assert_eq!(
            app.apply_edit(
                &id,
                Edit::ProjectDetails {
                    display_name: "New".into(),
                    path: "workspace/new".into(),
                    kind: ProjectKind::Frontend.key().into(),
                },
            ),
            Some("Project updated.")
        );
        assert_eq!(
            app.apply_edit(&id, Edit::ResetProjectOverrides),
            Some("Project reset to detected values.")
        );
        Ok(())
    }

    #[test]
    fn apply_loaded_and_scanned_emit_notifications() -> Result<()> {
        let mut app = Dashboard {
            loading: true,
            ..Default::default()
        };
        assert!(!app.apply_loaded(Err(anyhow::anyhow!("corrupt"))));
        assert!(!app.loading);
        assert_eq!(app.notifications.last().unwrap().level, "error");
        assert!(app.storage_error.as_deref().unwrap().contains("read-only"));

        let mut app = Dashboard {
            loading: true,
            ..Default::default()
        };
        let report = ScanReport {
            root: PathBuf::from("workspace"),
            projects: vec![],
            visited_directories: 1,
            skipped_entries: 0,
            elapsed_ms: 1,
        };
        app.apply_scanned(Ok(Some(report)));
        assert_eq!(
            app.notifications.last().unwrap().message,
            "Scan complete · 0 projects found."
        );
        assert_eq!(app.notifications.last().unwrap().level, "success");

        app.apply_scanned(Err(anyhow::anyhow!("permission denied")));
        assert_eq!(app.notifications.last().unwrap().level, "error");
        assert!(
            app.notice
                .as_deref()
                .unwrap()
                .contains("Scan failed · permission denied")
        );

        app.apply_scanned(Ok(None));
        assert_eq!(app.notifications.last().unwrap().level, "info");
        assert_eq!(app.notifications.last().unwrap().message, "Scan cancelled.");
        Ok(())
    }
}
