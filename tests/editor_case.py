"""Loaded only in the isolated editor profile created by run_editor_test.py."""

import json
import os
from pathlib import Path
import threading
import time
import traceback
from unittest.mock import patch

import sublime
from Cratewright import workspace


base = Path(os.environ["CRATEWRIGHT_TEST_DIR"])
passed = []


def require(condition, label):
    if not condition:
        raise AssertionError(label)
    passed.append(label)


def actions(window):
    # Drive the same picker callback that receives a user's selected row.
    with patch.object(sublime.Window, "show_quick_panel", autospec=True) as picker:
        window.run_command("cratewright_workspace_actions")
    if picker.called:
        _, rows, select = picker.call_args.args
        return rows, select
    return [], None


def open_folder(window, path):
    with patch.object(sublime, "select_folder_dialog", side_effect=lambda accept: accept(path)):
        window.run_command("cratewright_open_workspace")


def panel_text(window):
    panel = window.find_output_panel(workspace.PANEL)
    return panel.substr(sublime.Region(0, panel.size())) if panel else ""


def wait_for(predicate, label):
    deadline = time.monotonic() + 8
    while not predicate():
        if time.monotonic() >= deadline:
            raise TimeoutError(label)
        yield


def exercise():
    alpha, beta = base / "alpha", base / "beta"
    original = sublime.active_window()
    original.set_project_data({"folders": [{"path": str(base / "other")}]})
    open_folder(original, str(alpha))
    window = sublime.active_window()
    require(window.id() != original.id() and original.folders() == [str(base / "other")],
            "Opening from an occupied window preserves the original project")
    require(window.folders() == [str(alpha)], "The sidebar opens alpha")
    rows, select_alpha = actions(window)
    require(rows == ["Open " + str(alpha / "Cargo.toml"), "Check " + str(alpha / "Cargo.toml")],
            "Workspace actions target alpha's manifest")
    window.run_command("cratewright_workspace_actions")
    yield
    window.run_command("select")
    yield from wait_for(lambda: window.find_open_file(str(alpha / "Cargo.toml")), "open manifest")
    require(window.active_view().file_name() == str(alpha / "Cargo.toml"),
            "Selecting Open in the native action picker opens the alpha manifest")
    open_folder(window, None)
    open_folder(window, str(base))
    require(window.folders() == [str(alpha)], "Cancel and invalid selection preserve alpha")

    (alpha / "Cargo.toml").write_text("[package\n")
    select_alpha(1)
    yield from wait_for(lambda: "error" in panel_text(window), "Cargo parse error for alpha")
    require(str(alpha / "Cargo.toml") in panel_text(window), "Real Cargo error is visible for alpha")

    # Queue a completion from alpha until after switching away and back.
    started, release, delivered = threading.Event(), threading.Event(), threading.Event()
    real_timeout = sublime.set_timeout
    worker_thread = []

    def delayed_check(manifest):
        worker_thread.append(threading.current_thread())
        started.set()
        if not release.wait(5):
            raise TimeoutError("late check was never released")
        return "STALE ALPHA RESULT"

    def observe_schedule(callback, *args, **kwargs):
        if threading.current_thread() is worker_thread[0]:
            def observed_callback():
                callback()
                delivered.set()
            real_timeout(observed_callback, *args, **kwargs)
        else:
            real_timeout(callback, *args, **kwargs)

    with patch.object(workspace, "check_manifest", delayed_check):
        select_alpha(1)
        yield from wait_for(started.is_set, "late check started")

    open_folder(window, str(beta))
    rows, select_beta = actions(window)
    require(window.folders() == [str(beta)] and all(str(beta / "Cargo.toml") in row for row in rows)
            and len(rows) == 2, "Switch replaces alpha's sidebar and actions with beta's")
    require(not window.find_output_panel(workspace.PANEL), "Switch clears alpha diagnostics")
    select_alpha(1)
    require(window.id() not in workspace.pending_checks, "A stale alpha action cannot start a check")
    select_beta(1)
    yield from wait_for(lambda: "Cargo manifest is valid." in panel_text(window), "Cargo check for beta")
    require(str(alpha) not in panel_text(window), "Beta diagnostics contain only the beta result")
    open_folder(window, str(alpha))
    with patch.object(sublime, "set_timeout", observe_schedule):
        release.set()
        yield from wait_for(delivered.is_set, "stale completion delivered")
    require(not window.find_output_panel(workspace.PANEL), "Late results stay gone after A → B → A")

    actions(window)[1](1)
    yield from wait_for(lambda: "error" in panel_text(window), "diagnostics before close")
    window.run_command("cratewright_close_workspace")
    require(not window.folders() and actions(window)[0] == [] and not panel_text(window),
            "Close removes the workspace, its actions and diagnostics")
    require(window.find_open_file(str(alpha / "Cargo.toml")) is not None, "Close preserves open buffers")
    require(workspace.CratewrightWorkspaceActionsCommand(window).is_visible() is False
            and workspace.CratewrightCloseWorkspaceCommand(window).is_visible() is False,
            "Workspace-only palette commands are hidden after close")


def plugin_loaded():
    (base / "other").mkdir(exist_ok=True)
    steps = exercise()

    def advance():
        outcome = {"passed": passed, "build": sublime.version()}
        try:
            next(steps)
        except StopIteration:
            pass
        except Exception:
            outcome["error"] = traceback.format_exc()
        else:
            sublime.set_timeout(advance, 50)
            return
        staging = base / "result.tmp"
        staging.write_text(json.dumps(outcome))
        staging.replace(base / "result.json")
        sublime.set_timeout(lambda: sublime.run_command("exit"), 100)

    sublime.set_timeout(advance, 500)
