# Project Analyser

A read-only desktop dashboard for finding software projects in one or more folders. The Rust scanner and storage code drive a native window (`tao`) that hosts the dashboard in the operating system's WebView (`wry`). The interface is the Linear-style design from `temp/Design 3`, embedded in the binary: it needs no network access and no Node tooling.

## Build and run

Use a current stable Rust toolchain (1.90 or newer) and the checked-in `Cargo.lock`.

### Windows (x86-64 MSVC)

The executable is a Windows GUI app and does not open its own console window. The current version is shown next to the logo and in the window title.

Install Visual Studio Build Tools with **Desktop development with C++**. The WebView2 runtime ships with Windows 11 and current Windows 10 updates; install the Evergreen runtime from Microsoft if it is missing.

```powershell
cargo run --locked
# or an optimized build:
cargo build --release --locked
Start-Process .\target\release\project-analyser.exe
```

### Arch Linux (x86-64)

```bash
sudo pacman -Syu --needed base-devel rust pkgconf gtk3 webkit2gtk-4.1 xdg-desktop-portal
cargo build --release --locked
./target/release/project-analyser
```

If you already use `rustup`, use its stable toolchain instead of the `rust` package. The folder picker needs a desktop portal backend for your desktop. The release archive targets Arch Linux; it is not a portable binary for arbitrary distributions.

## Use the dashboard

1. **Scan folders.** Click **+ Choose folder** (or **Start scan** on first launch) and select one or more folders. A folder inside an already selected folder is covered by its parent. Adding a folder refreshes the inventory across all selected roots automatically. Remove a folder with **×** while no scan is running.
2. **Start scan / Rescan.** The header shows `Scanning · n of m folders`. Use **Cancel scan** to stop; a cancelled scan keeps the previous results. On launch the last saved results appear immediately ("Cached … · refreshing") while a fresh scan runs.
3. **Browse.** The sidebar groups project types under **Web**, **Mobile**, **Build system**, and **Other**. Every project has one primary type; the sidebar, inventory, project details, and statistics use the same labels. Click a type again to clear it.
4. **Filter.** **Search projects…** (`Ctrl+F` / `Cmd+F`) matches display and detected names, current and detected path, type, stack, components, Git host/owner/repository, summary, notes, to-dos, tags, versions, and status. Press `Escape` in a search field to clear it. The **+ Filter** platform and DSL options can match projects with a different primary type. **☆ Starred** shows favorites only. **Search version label…** matches version labels. **Display** groups by type and toggles the details pane.
5. **Project details.** Use **Open folder** next to the path or **Open in browser** next to the Git repository. Click **Edit** (or **Change** on the **Type** row) to override the project's display name, path, or type; edited overrides persist across future rescans and are not reverted to the detected state. Use **Reset to detected** to restore the scanner's path and type. If a moved project is later scanned at its edited path, its metadata carries over. The details also contain status, stack, tags, versions, summary, notes, to-dos, and status history. The project's Markdown **Scratchpad** is separate from notes and to-dos. Pick **Write**, **Split**, or **Preview**, then click **Save scratchpad**.
6. **Idea board.** Open **Idea board → + New idea** for an independent project idea. Add a title, Markdown, tags, and a status, then click **Save idea**. Search (`Ctrl+F` / `Cmd+F`) by title, tags, or the opening snippet, or filter by status. Choose **Promoted** and select an existing scanned project to link the idea; this doesn't create any files or folders. **Ctrl+Enter** saves in either editor. Unsaved idea and scratchpad drafts are checkpointed automatically and marked with a **Draft** badge after reopening.
7. **Statistics.** Totals, active, starred, Git coverage, version-labelled, open to-dos, projects by type, top languages and frameworks, status, Git hosts, owners, scan activity, tags, versions, to-do completion, and recent status changes. These figures cover the whole workspace regardless of filters. **Export** writes them as JSON.

Classification is heuristic. Android and iOS use native platform evidence; Flutter, React Native, and Expo can appear as **Cross-platform** without that evidence. **Library / SDK**, **CLI tool**, **Data / ML**, and **DevOps / Infra** use signals such as declared package exports or commands, machine-learning dependencies, and Terraform or Helm manifests. Gradle is a build tool, not a mobile signal.

Git metadata comes from local configuration and refs only. **Tracking refs do not verify that your commits were pushed.** Scanning never contacts a Git host. The explicit **Open in browser** action opens the detected primary remote as an HTTPS address in your default browser, without Git credentials or query parameters.

## Local data and interruption recovery

**The scanner does not modify, execute, or upload scanned projects.** Display names, summaries, notes, tags, version labels, status tags and history, to-dos, Markdown scratchpads, standalone ideas, favorites, scan folders, scan history, and the latest inventory are saved to the app's `dashboard.json` (on Windows, `%LOCALAPPDATA%\Workspace Tools\Project Analyser\data\dashboard.json`; on Linux, `~/.local/share/projectanalyser/dashboard.json`). Click **Open data folder** in the sidebar to open the directory containing `dashboard.json`. Earlier versions' data is read and upgraded in place. Project metadata is keyed by project path, so moving or renaming projects does not carry it over.

Project text fields autosave. Idea and scratchpad drafts are checkpointed automatically (short debounce plus flush on close/unload) without replacing the saved entries; use the editor's **Save** button to publish those changes. A normal window close flushes recent input and waits for pending writes. Writes are atomic: if the app or its terminal is forcibly stopped, reopen it to restore the last completed checkpoint and start a fresh scan. Input typed since that checkpoint may be lost. Markdown previews work offline: raw HTML is shown as text, and links and images are not loaded.

Scans, folder changes, project edits, board actions, recovered drafts, saves, errors, and statistics exports display toast notifications. Persistent errors also appear in the dismissible dashboard notice bar so you can review them and retry a local save when offered.

The embedded page can only load its own assets, cannot open other URLs or windows, and uses an incognito WebView. Only a typed set of commands reaches Rust. On Windows, WebView2 still needs a runtime data directory. The app uses `%LOCALAPPDATA%\Workspace Tools\Project Analyser\cache\WebView2`, separate from `data\dashboard.json`, or `WebView2` inside `PROJECT_ANALYSER_DATA_DIR` when overridden. It no longer creates `project-analyser.exe.WebView2` beside the executable. After closing old instances, older `data\WebView2` folders (from v4.0.0–v4.0.2) and `project-analyser.exe.WebView2` folders (pre-v4.0.0) can be safely deleted; they are not the dashboard database.

## Development and releases

```text
cargo fmt --all -- --check
cargo test --locked
cargo test --locked --no-default-features
cargo clippy --locked --all-targets -- -D warnings
```

To measure the scanner alone on a local 500-project fixture, run `cargo test --locked --no-default-features measures_many_project_folders -- --ignored --nocapture`. To log the time until the page asks for data, set `PROJECT_ANALYSER_LOG_STARTUP=1` and launch an already built binary.

On Windows, run `./scripts/validate-windows.ps1 -Detach` to run the checks and release build independently of the terminal. Each run writes `pid.txt`, `stdout.log`, `stderr.log`, and a final `exit-code.txt` under `target/validation/windows-*`. Use `./scripts/validate-windows.ps1 -Status` from a new terminal to see the latest logs and worker status, or add `-RunName windows-…` for a specific run. Exit code `0` means all checks passed. If the worker stopped without recording an exit code, inspect the logs before retrying.

[Build and release](.github/workflows/build-release.yml) runs **only on manual dispatch**. Branch pushes, tag pushes, and pull requests do not start it.

1. Make sure this workflow is on the default branch and a `v`-prefixed tag (for example, `v0.2.0`) already exists on GitHub at the commit you want to release.
2. Go to **Actions → Build and release → Run workflow** and enter the tag in the required `release_tag` field. From the GitHub CLI, you can also run `gh workflow run build-release.yml -f release_tag=v0.2.0`.
3. The workflow checks the tagged dashboard scripts for JavaScript syntax errors and runs Rust tests with and without the GUI feature on Windows x86-64 and Arch Linux x86-64. The dashboard stays embedded in the binary and does not require Node at runtime. After both builds succeed, it publishes the archives, bundled font licenses within the archives, and `SHA256SUMS`. A rerun can resume a draft without overwriting an already published release.

The workflow checks out the commit referenced by the remote tag, not the current default branch. A fix on the default branch does not change an existing tag; create and push a new tag containing the fix before dispatching a new release. To check a tag from your terminal, run `git ls-remote --refs origin refs/tags/v0.2.0` with your actual tag name. If the command succeeds but prints nothing, the tag is not on GitHub. If that tag exists locally and points to the intended commit, push it with `git push origin tag v0.2.0` (substituting your tag) before dispatching the workflow.

Closing your local terminal after dispatch does not stop the hosted run. Reopen the workflow in GitHub Actions to check its status.

Embedded fonts: Inter and JetBrains Mono, both under the SIL Open Font License (`src/ui/web/*-OFL.txt`).
