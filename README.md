# Cratewright

Cratewright is a native Linux editor for Rust projects. Open a Cargo workspace to edit source files, inspect dependencies, jump to definitions, and run offline checks. The repository also includes the original [Sublime Text package](#sublime-text-prototype).

## Build and launch

Use a Linux graphical session with X11 or Wayland, a system linker, and a Rust toolchain with Cargo that supports the 2024 edition. From a fresh checkout, build with the repository’s lockfile and open the project picker.

```sh
git clone https://github.com/DreadChurka/Cratewright.git
cd Cratewright
cargo run --locked -- --welcome
```

The executable accepts a workspace directory or a manifest path. To try it on Cratewright’s own sources, run this from the repository root.

```sh
./target/debug/cratewright Cargo.toml
```

## Open and check a workspace

Cratewright starts in fullscreen. Press **F11** or use **Exit fullscreen** in the toolbar to return to a window.

From the launcher, select a Cargo project on the welcome screen or choose **Open project…** to browse folders or paste a manifest path. On Corellia the picker starts in `/apps_01/Projects`. Set `CRATEWRIGHT_PROJECTS_DIR` to choose another starting directory. **New project…** creates a Rust application, library, or Cargo workspace with a starter application in the selected folder and opens it.

Open a source file from **Files**, edit it, and press **Ctrl+S** to save. **Save & check** saves the active buffer and runs `cargo check --workspace --offline` in the background. The Output panel shows Cargo’s diagnostics. Dependencies must already be available locally for offline checks. Choose **Open project…** to switch. Cratewright prompts before leaving unsaved edits.

The **Cargo** sidebar shows the resolved workspace members and dependencies, including package IDs, enabled features, targets, and toolchain versions. Expand a package to open its manifest or a target’s source. Registry and Git packages opened here are read-only. Choose **Reload from disk** after saving manifest changes.

## GitHub

Open **GitHub** in the project sidebar to see open pull requests and issues for the workspace’s GitHub repository. The panel shows up to 20 of each, most recently updated first. Select an item to open it in your browser, or select a section heading for the full list. **Refresh** fetches the latest changes.

Install the GitHub CLI (`gh`) and sign in with `gh auth login`. The panel uses the CLI’s credentials and resolves the repository from the project directory.

## Rust editing

Hover over a Rust symbol to see its signature and documentation. Press **F12** at the cursor or **Ctrl+click** a symbol to open its definition. Cratewright uses rust-analyzer with the current buffer, including unsaved edits. The first lookup waits for workspace indexing. Install the Rust components with `rustup component add rust-analyzer rust-src`.

Rust files use syntax colors for keywords, function and method calls, macros, types, literals, and comments. Completion suggests identifiers from the current buffer, Rust keywords, and common standard-library names. Use **Settings** to turn automatic suggestions on or off and change the minimum prefix length. **Ctrl+Space** opens suggestions manually. Use the arrow keys to select, **Enter** or **Tab** to accept, and **Escape** to dismiss. Mouse selection and undo are supported. Settings persist in the user configuration directory.

On Ubuntu GNOME with XWayland available, Cratewright requests the window manager’s native frame so its controls follow the desktop theme and button layout.

## Linux applications menu

Run `./linux/install.sh` from the Cratewright directory to install the executable, icon, and per-user desktop entry. The installer uses Cargo, GNU install, and desktop-file-utils. Open **Applications** and search for **Cratewright**. Rerun the installer after an upgrade.

The installer places the binary in `~/.local/bin` and the launcher and icon under `${XDG_DATA_HOME:-$HOME/.local/share}`. To launch from a terminal, run `~/.local/bin/cratewright --welcome`.

## Test the native editor

Run the Rust tests from the repository root. To exercise a live window and a stdio MCP client, install Python 3 and Xvfb and run the smoke test as well.

```sh
cargo test --locked
cargo build --locked
xvfb-run -a python3 tests/mcp_window.py target/debug/cratewright
```

The smoke test opens a temporary Cargo project, reads a source file, replaces its buffer, and checks that stale replacements fail and the file on disk retains its original contents.

### Playwright integration

On Linux with Node.js, Playwright Test (`@playwright/test`) and an X11 display or Xvfb, run these commands from the Cratewright directory.

```sh
cargo build --locked
playwright test -c tests/playwright/playwright.config.cjs
```

Import `test` and `expect` from `tests/playwright/fixture.cjs`. Each test requesting `editor` gets its own running native window, temporary Cargo workspace and private MCP connection. Use `editor.open(relativePath)`, `editor.read()` and `editor.replace(snapshot, text)` to exercise editor behavior. The `workspace` fixture supplies the directory for disk assertions. Tests run concurrently and clean up their own instances. Set `CRATEWRIGHT_BIN` to test an installed executable. These hooks exercise the editor model through its live MCP API. Visual and pointer interactions require a desktop UI driver.

## Agent messages

Open **Agents** and use **Dock** to choose **Left**, **Right**, **Top**, **Bottom**, or **Floating**. Drag the divider to resize a docked panel. The editor remembers the dock location across restarts. Click **Agents** again to hide or reopen it.

Choose **Codex** or **Claude** to chat in the current workspace. Install and sign in to the corresponding local CLI (`codex` or `claude`) and make sure it is on the editor’s PATH. Press **Send** or **Ctrl+Enter**. Each agent keeps its own draft and conversation per workspace while the window is open. **Share via MCP** makes the live buffer available to Claude and to a Codex client configured as described below.

Choose **Agents → Mailbox** to message a named Corellia agent through the local agent bus. Enter its mailbox name, such as `ada`. Messages come from `cratewright`; replies addressed there appear automatically. The broker retains mailbox history across restarts. This mode requires `curl` and the local broker.

## Connect an MCP client

Click **Share via MCP** in the window you want to share, then **Copy MCP config**. Add the configuration to a local MCP client and connect using stdio. For clients with separate fields, use the absolute path to the built `cratewright` executable as the command and `--mcp` as its sole argument. Both processes must run as the same Linux user with the same private `XDG_RUNTIME_DIR`. To start a window with sharing already active, run `cratewright --share /path/to/workspace`.

The client can use `read_editor` to see the active buffer and Cargo output, `open_file` to select a workspace file, and `replace_buffer` to edit the live buffer. Replacements must match the path and previous text. Review edits and save in the IDE. Switching or closing the workspace, exiting the app, or clicking **Stop MCP** disconnects clients. One window can share at a time.

## Sublime Text prototype

Cratewright opens local Cargo workspaces in Sublime Text. Sprint 1 targets Linux with Sublime Text build 4215 and Cargo on the editor's PATH or in `~/.cargo/bin`.

Copy or symlink the `Cratewright` directory beside `User` in the directory opened by **Preferences → Browse Packages**. From the command palette, run **Cratewright: Open or Switch Cargo Workspace…** and choose a directory containing `Cargo.toml`. Cratewright opens a separate window if the current window already holds a project or sidebar folders.

**Cratewright: Workspace Actions…** lets you open the active manifest or check it offline with Cargo. The check displays Cargo’s message and the full manifest path in an output panel. To switch, run the open command again in the Cratewright window. **Cratewright: Close Cargo Workspace** removes its sidebar folder, actions and diagnostics. Open file buffers stay available for editing and saving.

Sublime Text build 4215 asks each palette command’s `WindowCommand.is_visible()` for a boolean when building the menu. A guard inside `run()` alone leaves an inactive command visible. The two workspace-only commands implement that hook and expose only availability. The editor test checks this behavior after close.

## Editor acceptance test

With Xvfb, Python 3 and Cargo installed, run the following from the repository root, supplying the path to the Sublime Text executable. The test starts a separate editor process with a temporary home, profile and two Cargo fixtures. It drives the package commands and their picker callbacks in the editor.

```sh
xvfb-run -a python3 tests/run_editor_test.py /path/to/sublime_text
```

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| Cargo reports a missing dependency during an offline check | Run `cargo fetch` from the workspace in a terminal with network access. Then choose **Reload from disk** and retry **Save & check**. |
| Hover or go-to-definition appears unresponsive | Check that `rust-analyzer --version` succeeds and allow time for indexing after opening a workspace. |
| An MCP client cannot connect | Open the workspace, enable **Share via MCP**, and use **Copy MCP config** from that window. Verify both processes use the same private runtime directory. |
| A save reports that the file changed on disk | Compare the on-disk file with the active buffer before reconciling the two versions. Cratewright retains the unsaved text when it detects a conflict. |

## License

Cratewright is distributed under the [GNU General Public License, version 3](LICENSE).
