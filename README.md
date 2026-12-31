# Project Analyzer

Project Analyzer is a read-only desktop dashboard for finding and organizing the software projects on your machine. Point it at one or more folders and it detects projects, classifies them by type (web, mobile, build system, desktop, CLI, library, data/ML, infrastructure), reads their stack and local Git metadata, and lets you add your own notes, statuses, tags, version labels, to-dos, and ideas. The Rust scanner and storage code drive a native window (`tao`) that hosts an embedded HTML dashboard in the operating system's WebView (`wry`). The dashboard is compiled into the binary, so it needs no network access and no Node tooling at runtime.

![Project Analyzer dashboard: project inventory grouped by type with the details pane](docs/screenshot.png)

![Statistics view](docs/statistics.png)

<sub>Screenshots show the embedded dashboard rendered with sample data.</sub>

## Features

- **Multi-folder scanning.** Choose one or more root folders; nested selections are covered by their parent. Scans run in the background, can be cancelled, and the last saved inventory appears immediately on launch while a fresh scan runs.
- **Project classification.** Every project gets one primary type, grouped under **Web** (Frontend, Backend, Full-stack), **Mobile** (Android, iOS, Android + iOS, Cross-platform), **Build system** (Gradle Groovy/Kotlin DSL), and **Other** (Desktop app, Library / SDK, CLI tool, Data / ML, DevOps / Infra, General / tooling).
- **Stack detection** from manifests such as `package.json`, `Cargo.toml`, `go.mod`, `pyproject.toml`, `pubspec.yaml`, `build.gradle(.kts)`, `pom.xml`, `Package.swift`, `composer.json`, `Gemfile`, `mix.exs`, `.csproj`, Terraform, and Helm charts — recognizing frameworks like React, Next.js, Vue, Svelte, Angular, Tauri, Electron, Flutter, React Native, Expo, Axum, Django, FastAPI, Spring Boot, Rails, Laravel, PyTorch, and TensorFlow.
- **Local Git metadata.** Remote host, owner, and repository are read from local configuration and refs only; scanning never contacts a Git host.
- **Search and filters.** Full-text project search (`Ctrl+F` / `Cmd+F`), platform and DSL filters, starred projects, version-label search, and grouping by type.
- **Project details and editing.** Override display name, path, or type (overrides persist across rescans, with **Reset to detected**), and track status, tags, versions, summary, notes, to-dos, status history, and a per-project Markdown scratchpad.
- **Idea board.** Standalone project ideas with Markdown, tags, and status; promoted ideas can be linked to a scanned project.
- **Statistics.** Workspace-wide totals, projects by type, top languages and frameworks, status, Git hosts and owners, scan activity, tags, versions, and to-do completion, exportable as JSON.
- **Safe and offline.** The scanner does not modify, execute, or upload scanned projects. Drafts are checkpointed automatically, and writes are atomic.

## Tech stack

- **Rust** (edition 2024, minimum 1.90)
- **tao** (native window) and **wry** (system WebView: WebView2 on Windows, WebKitGTK on Linux)
- **rfd** (folder picker), **pulldown-cmark** (Markdown preview), **opener** (open folders/URLs)
- **ignore** / **globset** (directory walking), **serde** with JSON/TOML/YAML and **roxmltree** (manifest parsing)
- Dashboard: plain HTML, CSS, and JavaScript in [`src/ui/web`](src/ui/web), embedded with `include_bytes!`

## Getting started

### Prerequisites

A current stable Rust toolchain (1.90 or newer). Builds use the checked-in `Cargo.lock`.

**Windows (x86-64 MSVC):** Visual Studio Build Tools with **Desktop development with C++**. The WebView2 runtime ships with Windows 11 and current Windows 10 updates; install the Evergreen runtime from Microsoft if it is missing.

**Arch Linux (x86-64):**

```bash
sudo pacman -Syu --needed base-devel rust pkgconf gtk3 webkit2gtk-4.1 xdg-desktop-portal
```

If you already use `rustup`, use its stable toolchain instead of the `rust` package. The folder picker needs a desktop portal backend for your desktop.

### Build and run

```bash
git clone https://github.com/Joel-Dandin/Project-Analyzer.git
cd Project-Analyzer

# development build
cargo run --locked

# optimized build
cargo build --release --locked
./target/release/project-analyser            # Linux
```

On Windows, start `.\target\release\project-analyser.exe`. It is a GUI app and does not open its own console window. The current version is shown next to the logo and in the window title.

Release archives target Windows x86-64 and Arch Linux x86-64; the Linux build is not a portable binary for arbitrary distributions.

## Using the dashboard

1. **Scan folders.** Click **+ Choose folder** (or **Start scan** on first launch) and select one or more folders. Adding a folder refreshes the inventory across all selected roots automatically. Remove a folder with **×** while no scan is running.
2. **Start scan / Rescan.** The header shows `Scanning · n of m folders`. Use **Cancel scan** to stop; a cancelled scan keeps the previous results. On launch the last saved results appear immediately ("Cached … · refreshing") while a fresh scan runs.
3. **Browse.** The sidebar groups project types under **Web**, **Mobile**, **Build system**, and **Other**. The sidebar, inventory, project details, and statistics use the same labels. Click a type again to clear it.
4. **Filter.** **Search projects…** (`Ctrl+F` / `Cmd+F`) matches display and detected names, current and detected path, type, stack, components, Git host/owner/repository, summary, notes, to-dos, tags, versions, and status. Press `Escape` in a search field to clear it. The **+ Filter** platform and DSL options can match projects with a different primary type. **☆ Starred** shows favorites only. **Search version label…** matches version labels. **Display** groups by type and toggles the details pane.
5. **Project details.** Use **Open folder** next to the path or **Open in browser** next to the Git repository. Click **Edit** (or **Change** on the **Type** row) to override the project's display name, path, or type; edited overrides persist across future rescans. Use **Reset to detected** to restore the scanner's path and type. If a moved project is later scanned at its edited path, its metadata carries over. The project's Markdown **Scratchpad** is separate from notes and to-dos: pick **Write**, **Split**, or **Preview**, then click **Save scratchpad**.
6. **Idea board.** Open **Idea board → + New idea** for an independent project idea. Add a title, Markdown, tags, and a status, then click **Save idea**. Search by title, tags, or the opening snippet, or filter by status. Choose **Promoted** and select an existing scanned project to link the idea; this doesn't create any files or folders. **Ctrl+Enter** saves in either editor. Unsaved idea and scratchpad drafts are checkpointed automatically and marked with a **Draft** badge after reopening.
7. **Statistics.** These figures cover the whole workspace regardless of filters. **Export** writes them as JSON.

Classification is heuristic. Android and iOS use native platform evidence; Flutter, React Native, and Expo can appear as **Cross-platform** without that evidence. **Library / SDK**, **CLI tool**, **Data / ML**, and **DevOps / Infra** use signals such as declared package exports or commands, machine-learning dependencies, and Terraform or Helm manifests. Gradle is a build tool, not a mobile signal.

Git metadata comes from local configuration and refs only. **Tracking refs do not verify that your commits were pushed.** The explicit **Open in browser** action opens the detected primary remote as an HTTPS address in your default browser, without Git credentials or query parameters.

## Local data and interruption recovery

Display names, summaries, notes, tags, version labels, status tags and history, to-dos, Markdown scratchpads, standalone ideas, favorites, scan folders, scan history, and the latest inventory are saved to the app's `dashboard.json`:

- Windows: `%LOCALAPPDATA%\Workspace Tools\Project Analyser\data\dashboard.json`
- Linux: `~/.local/share/projectanalyser/dashboard.json`

Click **Open data folder** in the sidebar to open the directory containing `dashboard.json`. Earlier versions' data is read and upgraded in place. Project metadata is keyed by project path, so moving or renaming projects outside the app does not carry it over.

Project text fields autosave. Idea and scratchpad drafts are checkpointed automatically (short debounce plus flush on close/unload) without replacing the saved entries; use the editor's **Save** button to publish those changes. A normal window close flushes recent input and waits for pending writes. Writes are atomic: if the app is forcibly stopped, reopen it to restore the last completed checkpoint and start a fresh scan. Input typed since that checkpoint may be lost. Markdown previews work offline: raw HTML is shown as text, and links and images are not loaded.

Scans, folder changes, project edits, board actions, recovered drafts, saves, errors, and statistics exports display toast notifications. Persistent errors also appear in the dismissible notice bar so you can review them and retry a local save when offered.

The embedded page can only load its own assets, cannot open other URLs or windows, and uses an incognito WebView. Only a typed set of commands reaches Rust. On Windows, WebView2 still needs a runtime data directory: the app uses `%LOCALAPPDATA%\Workspace Tools\Project Analyser\cache\WebView2` (or `WebView2` inside `PROJECT_ANALYSER_DATA_DIR` when overridden), separate from `data\dashboard.json`. After closing old instances, older `data\WebView2` folders (v4.0.0–v4.0.2) and `project-analyser.exe.WebView2` folders (pre-v4.0.0) can be safely deleted; they are not the dashboard database.

## Project structure

```text
src/
  main.rs          Desktop entry point
  lib.rs           Library: scanner + storage (usable without the GUI)
  scanner/         Folder walking, manifest rules, Git metadata, classification
  storage.rs       dashboard.json persistence, annotations, atomic writes
  storage/         Drafts and idea board storage
  ui/              tao/wry window, IPC commands, embedded asset server
  ui/web/          Dashboard HTML, CSS, JavaScript, and fonts
tests/             Scanner and project-type integration tests
scripts/           validate-windows.ps1 (Windows check/build runner)
assets/            App icon
.github/workflows/ Manual build-and-release workflow
```

The GUI is behind the default `gui` Cargo feature; `--no-default-features` builds and tests only the scanner and storage library.

## Development

```bash
cargo fmt --all -- --check
cargo test --locked
cargo test --locked --no-default-features
cargo clippy --locked --all-targets -- -D warnings
```

To measure the scanner alone on a local 500-project fixture, run `cargo test --locked --no-default-features measures_many_project_folders -- --ignored --nocapture`. To log the time until the page asks for data, set `PROJECT_ANALYSER_LOG_STARTUP=1` and launch an already built binary.

On Windows, run `./scripts/validate-windows.ps1 -Detach` to run the checks and release build independently of the terminal. Each run writes `pid.txt`, `stdout.log`, `stderr.log`, and a final `exit-code.txt` under `target/validation/windows-*`. Use `./scripts/validate-windows.ps1 -Status` from a new terminal to see the latest logs and worker status, or add `-RunName windows-…` for a specific run. Exit code `0` means all checks passed. If the worker stopped without recording an exit code, inspect the logs before retrying.

## Releases

[Build and release](.github/workflows/build-release.yml) runs **only on manual dispatch**. Branch pushes, tag pushes, and pull requests do not start it.

1. Make sure this workflow is on the default branch and a `v`-prefixed tag (for example, `v0.2.0`) already exists on GitHub at the commit you want to release.
2. Go to **Actions → Build and release → Run workflow** and enter the tag in the required `release_tag` field, or run `gh workflow run build-release.yml -f release_tag=v0.2.0`.
3. The workflow checks the tagged dashboard scripts for JavaScript syntax errors and runs Rust tests with and without the GUI feature on Windows x86-64 and Arch Linux x86-64. After both builds succeed, it publishes the archives (with bundled font licenses) and `SHA256SUMS`. A rerun can resume a draft without overwriting an already published release.

The workflow checks out the commit referenced by the remote tag, not the current default branch. A fix on the default branch does not change an existing tag; create and push a new tag containing the fix before dispatching a new release. To check a tag, run `git ls-remote --refs origin refs/tags/v0.2.0`. If the command succeeds but prints nothing, the tag is not on GitHub; push it with `git push origin tag v0.2.0` before dispatching the workflow.

Closing your local terminal after dispatch does not stop the hosted run. Reopen the workflow in GitHub Actions to check its status.

## Third-party assets

Embedded fonts: Inter and JetBrains Mono, both under the SIL Open Font License (`src/ui/web/*-OFL.txt`).
