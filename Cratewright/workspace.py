from pathlib import Path
import shutil
import subprocess
import threading

import sublime
import sublime_plugin


FOLDER_MARKER = "cratewright_workspace"
PANEL = "cratewright_diagnostics"
# Window-local identity also invalidates callbacks when A is reopened after A → B.
workspace_epochs = {}
pending_checks = {}


def active_manifest(window):
    for folder in (window.project_data() or {}).get("folders", []):
        if folder.get(FOLDER_MARKER):
            root = Path(folder["path"])
            if not root.is_absolute() and window.project_file_name():
                root = Path(window.project_file_name()).parent / root
            return root.resolve() / "Cargo.toml"
    return None


def invalidate(window):
    workspace_epochs.pop(window.id(), None)
    pending_checks.pop(window.id(), None)
    if window.find_output_panel(PANEL):
        window.destroy_output_panel(PANEL)


def change_workspace(window, directory):
    if not window.is_valid():
        return
    if directory is not None:
        root = Path(directory).expanduser().resolve()
        if not (root / "Cargo.toml").is_file():
            sublime.status_message("Cratewright: Choose a folder containing Cargo.toml.")
            return
        if active_manifest(window) == root / "Cargo.toml":
            return
        if active_manifest(window) is None and (window.project_file_name() or window.folders()):
            # Keep pre-existing projects and their sidebar paths intact.
            sublime.run_command("new_window")
            fresh = sublime.active_window()
            if fresh is None or fresh.id() == window.id() or fresh.folders() or fresh.project_file_name():
                sublime.status_message("Cratewright: Open a new window and try again.")
                return
            window = fresh

    project = window.project_data() or {}
    folders = [folder for folder in project.get("folders", []) if not folder.get(FOLDER_MARKER)]
    if directory is not None:
        folders.append({"path": str(root), FOLDER_MARKER: True})
    project["folders"] = folders
    if active_manifest(window) is not None:
        window.run_command("hide_overlay")
    invalidate(window)
    window.set_project_data(project)


class CratewrightOpenWorkspaceCommand(sublime_plugin.WindowCommand):
    def run(self, directory=None):
        if directory is not None:
            change_workspace(self.window, directory)
            return

        def selected(path):
            if path:
                change_workspace(self.window, path)

        sublime.select_folder_dialog(selected)


class CratewrightCloseWorkspaceCommand(sublime_plugin.WindowCommand):
    def is_visible(self):
        return active_manifest(self.window) is not None

    def run(self):
        if self.is_visible():
            change_workspace(self.window, None)


def check_manifest(manifest):
    cargo = shutil.which("cargo") or str(Path.home() / ".cargo/bin/cargo")
    try:
        result = subprocess.run(
            [cargo, "metadata", "--offline", "--no-deps", "--format-version", "1",
             "--manifest-path", str(manifest)],
            cwd=manifest.parent, capture_output=True, text=True, errors="replace", timeout=30,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        return str(error)
    return result.stderr.strip() or (
        "Cargo manifest is valid." if result.returncode == 0 else
        "Cargo exited with code {}.".format(result.returncode)
    )


def start_check(window, manifest):
    ticket = object()
    pending_checks[window.id()] = ticket
    sublime.status_message("Cratewright: Checking {}…".format(manifest))

    def publish(message):
        if pending_checks.get(window.id()) is not ticket:
            return
        del pending_checks[window.id()]
        if not window.is_valid() or active_manifest(window) != manifest:
            return
        if window.find_output_panel(PANEL):
            window.destroy_output_panel(PANEL)
        panel = window.create_output_panel(PANEL)
        panel.run_command("append", {"characters": "{}\n{}\n".format(manifest, message)})
        window.run_command("show_panel", {"panel": "output." + PANEL})

    def worker():
        message = check_manifest(manifest)
        sublime.set_timeout(lambda: publish(message))

    threading.Thread(target=worker, daemon=True).start()


class CratewrightWorkspaceActionsCommand(sublime_plugin.WindowCommand):
    def is_visible(self):
        return active_manifest(self.window) is not None

    def run(self):
        window = self.window
        manifest = active_manifest(window)
        if manifest is None:
            return
        epoch = workspace_epochs.setdefault(window.id(), object())

        def selected(index):
            if workspace_epochs.get(window.id()) is not epoch or active_manifest(window) != manifest:
                return
            if index == 0:
                window.open_file(str(manifest))
            elif index == 1:
                start_check(window, manifest)

        label = str(manifest)
        window.show_quick_panel(["Open " + label, "Check " + label], selected)


class CratewrightWindowListener(sublime_plugin.EventListener):
    def on_pre_close_project(self, window):
        invalidate(window)

    def on_pre_close_window(self, window):
        invalidate(window)


def plugin_unloaded():
    for window in sublime.windows():
        invalidate(window)
