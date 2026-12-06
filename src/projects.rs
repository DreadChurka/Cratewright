use super::Action;
use eframe::egui;
use std::{
    env, fs, io,
    path::{Component, Path, PathBuf},
    process::{Command, Output},
    time::{Duration, Instant},
};

pub(super) fn run_tool(tool: &str, root: &Path, args: &[&str]) -> io::Result<Output> {
    let run = |exe: &Path| Command::new(exe).current_dir(root).args(args).output();
    match run(Path::new(tool)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound && root.is_dir() => {
            let bin = env::var_os("CARGO_HOME")
                .map(PathBuf::from)
                .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")))
                .ok_or(e)?
                .join("bin")
                .join(tool);
            run(&bin)
        }
        other => other,
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Application,
    Library,
    Workspace,
}

impl Kind {
    pub(super) fn create(self, parent: &Path, name: &str) -> io::Result<PathBuf> {
        let name = name.trim();
        if !matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        ) || name.contains('/')
            || name.is_empty()
        {
            return Err(io::Error::other("Enter a single folder name."));
        }
        let root = parent.join(name);
        if root.try_exists()? {
            return Err(io::Error::other(format!(
                "{} already exists. Choose another name.",
                root.display()
            )));
        }
        // Build in a private workspace so Cargo cannot change an enclosing manifest
        // or leave a partial project at the requested destination.
        let staging = tempfile::tempdir_in(parent)?;
        fs::write(
            staging.path().join("Cargo.toml"),
            "[workspace]\nexclude = [\"project\"]\n",
        )?;
        let project = staging.path().join("project");
        let (cwd, args) = match self {
            Self::Workspace => {
                fs::create_dir(&project)?;
                fs::write(
                    project.join("Cargo.toml"),
                    "[workspace]\nmembers = [\"app\"]\nresolver = \"3\"\n",
                )?;
                (
                    project.as_path(),
                    vec!["new", "--bin", "--vcs", "none", "app"],
                )
            }
            Self::Application | Self::Library => {
                let template = if self == Self::Library {
                    "--lib"
                } else {
                    "--bin"
                };
                (
                    staging.path(),
                    vec!["new", template, "--vcs", "none", "--name", name, "project"],
                )
            }
        };
        let out = run_tool("cargo", cwd, &args)?;
        if !out.status.success() {
            return Err(io::Error::other(
                String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            ));
        }
        rustix::fs::renameat_with(
            rustix::fs::CWD,
            &project,
            rustix::fs::CWD,
            &root,
            rustix::fs::RenameFlags::NOREPLACE,
        )?;
        Ok(root)
    }
}

fn is_project_path(path: &Path) -> bool {
    path.join("Cargo.toml").is_file()
        || (path.file_name().is_some_and(|n| n == "Cargo.toml") && path.is_file())
}

struct Folder {
    path: PathBuf,
    project: bool,
}
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Open,
    Create,
}

pub(super) struct Projects {
    dir: PathBuf,
    path_input: String,
    entries: Vec<Folder>,
    last_scan: Instant,
    mode: Option<Mode>,
    name: String,
    kind: Kind,
    error: String,
}

impl Default for Projects {
    fn default() -> Self {
        let home = env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let dir = env::var_os("CRATEWRIGHT_PROJECTS_DIR")
            .map(PathBuf::from)
            .into_iter()
            .chain([
                PathBuf::from("/apps_01/Projects"),
                home.join("Projects"),
                home,
            ])
            .find(|p| p.is_dir())
            .unwrap_or_else(|| PathBuf::from("."));
        let mut picker = Self {
            dir: dir.clone(),
            path_input: String::new(),
            entries: vec![],
            last_scan: Instant::now(),
            mode: None,
            name: String::new(),
            kind: Kind::Application,
            error: String::new(),
        };
        picker.navigate(&dir);
        picker
    }
}

impl Projects {
    fn navigate(&mut self, path: &Path) {
        self.last_scan = Instant::now();
        let listing = (|| -> io::Result<_> {
            let dir = path.canonicalize()?;
            let mut entries = vec![];
            for e in fs::read_dir(&dir)? {
                let p = e?.path();
                if p.is_dir()
                    && !p
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .starts_with('.')
                {
                    entries.push(Folder {
                        project: p.join("Cargo.toml").is_file(),
                        path: p,
                    });
                }
            }
            entries.sort_by(|a, b| b.project.cmp(&a.project).then_with(|| a.path.cmp(&b.path)));
            Ok((dir, entries))
        })();
        match listing {
            Ok((dir, entries)) => {
                self.path_input = dir.display().to_string();
                self.dir = dir;
                self.entries = entries;
                self.error.clear();
            }
            Err(e) => self.error = format!("{}: {e}", path.display()),
        }
    }

    pub(super) fn creation_error(&mut self, message: String) {
        self.mode = Some(Mode::Create);
        self.error = message;
    }

    pub(super) fn created_in(&mut self, parent: &Path) {
        self.navigate(parent);
        self.name.clear();
    }

    /// Draws the open/new buttons and reports whether either was clicked.
    pub(super) fn buttons(&mut self, ui: &mut egui::Ui) -> bool {
        let mut clicked = false;
        for (mode, label) in [
            (Mode::Open, "Open project…"),
            (Mode::Create, "New project…"),
        ] {
            if ui.button(label).clicked() {
                self.mode = Some(mode);
                self.navigate(&self.dir.clone());
                clicked = true;
            }
        }
        clicked
    }

    pub(super) fn welcome(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        if self.mode.is_none() {
            let interval = Duration::from_secs(2);
            if self.last_scan.elapsed() >= interval {
                self.navigate(&self.dir.clone());
            }
            ui.ctx()
                .request_repaint_after(interval.saturating_sub(self.last_scan.elapsed()));
        }
        ui.add_space(16.);
        ui.heading("Open or create a Rust project");
        ui.add_space(8.);
        ui.horizontal(|ui| {
            self.buttons(ui);
        });
        ui.separator();
        ui.label(format!("Cargo projects in {}", self.dir.display()));
        let mut action = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for entry in self.entries.iter().filter(|e| e.project) {
                if ui
                    .link(entry.path.file_name().unwrap_or_default().to_string_lossy())
                    .clicked()
                {
                    action = Some(Action::Open(entry.path.clone()));
                }
            }
            if !self.entries.iter().any(|e| e.project) {
                ui.weak("No Cargo projects in this folder.");
            }
        });
        action
    }

    pub(super) fn dialog(&mut self, ctx: &egui::Context) -> Option<Action> {
        let mode = self.mode?;
        let mut action = None;
        let modal = egui::Modal::new("projects".into()).show(ctx, |ui| {
            ui.set_width(440_f32.min(ctx.screen_rect().width() - 40.).max(200.));
            ui.heading(if mode == Mode::Open {
                "Open Rust project"
            } else {
                "Create Rust project"
            });
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(self.dir.parent().is_some(), egui::Button::new("Up"))
                    .clicked()
                {
                    if let Some(parent) = self.dir.parent().map(Path::to_owned) {
                        self.navigate(&parent);
                    }
                }
                let field = ui.text_edit_singleline(&mut self.path_input);
                if ui.button("Go").clicked()
                    || (field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    let path = self.dir.join(self.path_input.trim());
                    if mode == Mode::Open && is_project_path(&path) {
                        action = Some(Action::Open(path));
                    } else {
                        self.navigate(&path);
                    }
                }
            });
            let mut folder = None;
            egui::ScrollArea::vertical()
                .id_salt(&self.dir)
                .max_height(180.)
                .show(ui, |ui| {
                    for entry in &self.entries {
                        let name = entry.path.file_name().unwrap_or_default().to_string_lossy();
                        if mode == Mode::Open && entry.project {
                            if ui.link(format!("{name}  ·  Cargo project")).clicked() {
                                action = Some(Action::Open(entry.path.clone()));
                            }
                        } else if ui.selectable_label(false, format!("{name}/")).clicked() {
                            folder = Some(entry.path.clone());
                        }
                    }
                });
            if let Some(path) = folder {
                self.navigate(&path);
            }
            ui.separator();
            match mode {
                Mode::Open => {
                    let path = self.dir.join(self.path_input.trim());
                    if ui
                        .add_enabled(
                            is_project_path(&path),
                            egui::Button::new("Open this project"),
                        )
                        .clicked()
                    {
                        action = Some(Action::Open(path));
                    }
                }
                Mode::Create => {
                    ui.horizontal(|ui| {
                        ui.label("Name");
                        ui.text_edit_singleline(&mut self.name);
                    });
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.kind, Kind::Application, "Application");
                        ui.selectable_value(&mut self.kind, Kind::Library, "Library");
                        ui.selectable_value(&mut self.kind, Kind::Workspace, "Workspace with app");
                    });
                    ui.label(format!("Create in {}", self.dir.display()));
                    if ui
                        .add_enabled(
                            !self.name.trim().is_empty()
                                && self.path_input == self.dir.to_string_lossy(),
                            egui::Button::new("Create and open"),
                        )
                        .clicked()
                    {
                        action = Some(Action::Create(
                            self.dir.clone(),
                            self.name.trim().to_owned(),
                            self.kind,
                        ));
                    }
                }
            }
            if !self.error.is_empty() {
                ui.colored_label(ui.visuals().error_fg_color, &self.error);
            }
            if ui.button("Cancel").clicked() {
                self.mode = None;
            }
        });
        if action.is_some() || modal.should_close() {
            self.mode = None;
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Editor;
    use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, vec2};

    fn frame(editor: &mut Editor, ctx: &Context, events: Vec<Event>) -> Vec<(String, Pos2)> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800., 600.))),
            events,
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if let Some(action) = editor.projects.welcome(ui) {
                    editor.request(action, ctx);
                }
            });
            if let Some(action) = editor.projects.dialog(ctx) {
                editor.request(action, ctx);
            }
        });
        output
            .shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                Shape::Text(t) => Some((t.galley.text().to_owned(), t.pos + t.galley.size() / 2.)),
                _ => None,
            })
            .collect()
    }
    fn click(editor: &mut Editor, ctx: &Context, label: &str, offset: f32) {
        frame(editor, ctx, vec![]);
        let labels = frame(editor, ctx, vec![]);
        let pos = labels
            .iter()
            .rev()
            .find(|(t, _)| t == label)
            .unwrap_or_else(|| panic!("Missing {label}: {labels:?}"))
            .1
            + vec2(offset, 0.);
        for pressed in [true, false] {
            frame(
                editor,
                ctx,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
    }

    #[test]
    fn welcome_creates_and_browses_for_a_nested_project() {
        let temp = tempfile::tempdir().unwrap();
        let nested = temp.path().join("nested");
        fs::create_dir(&nested).unwrap();
        let ctx = Context::default();
        let mut editor = Editor::default();
        editor.projects.navigate(temp.path());
        click(&mut editor, &ctx, "New project…", 0.);
        click(&mut editor, &ctx, "nested/", 0.);
        click(&mut editor, &ctx, "Name", 65.);
        frame(&mut editor, &ctx, vec![Event::Text("sample".into())]);
        click(&mut editor, &ctx, "Create and open", 0.);
        let root = nested.join("sample");
        let w = editor.workspace.as_ref().unwrap();
        assert_eq!(w.document.path, root.join("src/main.rs"));
        assert!(
            run_tool("cargo", &root, &["check", "--offline"])
                .unwrap()
                .status
                .success()
        );
        editor.perform(Action::Close, &ctx).unwrap();
        editor.projects.navigate(temp.path());
        click(&mut editor, &ctx, "Open project…", 0.);
        click(&mut editor, &ctx, "nested/", 0.);
        click(&mut editor, &ctx, "sample  ·  Cargo project", 0.);
        assert_eq!(editor.workspace.unwrap().root, root);
    }

    #[test]
    fn welcome_finds_a_new_alias_and_picker_opens_its_directory() {
        let temp = tempfile::tempdir().unwrap();
        let projects = temp.path().join("Projects");
        fs::create_dir(&projects).unwrap();
        let source = Kind::Library.create(temp.path(), "actual").unwrap();
        let ctx = Context::default();
        let mut editor = Editor::default();
        editor.projects.navigate(&projects);
        frame(&mut editor, &ctx, vec![]);
        let alias = projects.join("cratewright");
        std::os::unix::fs::symlink(&source, &alias).unwrap();
        editor.projects.last_scan -= Duration::from_secs(3);
        click(&mut editor, &ctx, "cratewright", 0.);
        assert_eq!(editor.workspace.as_ref().unwrap().root, source);
        for button in ["Go", "Open this project"] {
            editor.perform(Action::Close, &ctx).unwrap();
            click(&mut editor, &ctx, "Open project…", 0.);
            editor.projects.path_input = alias.display().to_string();
            click(&mut editor, &ctx, button, 0.);
            assert_eq!(editor.workspace.as_ref().unwrap().root, source);
        }
    }

    #[test]
    fn create_library_and_virtual_workspace_preserves_existing_directory() {
        let dir = tempfile::tempdir().unwrap();
        for (kind, name) in [(Kind::Library, "library"), (Kind::Workspace, "workspace")] {
            let path = kind.create(dir.path(), name).unwrap();
            assert!(
                run_tool(
                    "cargo",
                    &path,
                    &["metadata", "--format-version", "1", "--offline"]
                )
                .unwrap()
                .status
                .success()
            );
            let manifest = fs::read(path.join("Cargo.toml")).unwrap();
            assert!(kind.create(dir.path(), name).is_err());
            assert_eq!(fs::read(path.join("Cargo.toml")).unwrap(), manifest);
        }
        assert!(dir.path().join("library/src/lib.rs").is_file());
        assert!(Kind::Workspace.create(dir.path(), "../escaped").is_err());
    }
}
