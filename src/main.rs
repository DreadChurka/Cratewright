mod chat;
mod code;
mod github;
mod inspector;
mod mcp;
mod navigation;
mod projects;
use eframe::egui;

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};
struct Workspace {
    root: PathBuf,
    document: Document,
}

struct Document {
    path: PathBuf,
    text: String,
    saved: String,
    read_only: bool,
}

impl Workspace {
    fn open(path: &Path) -> io::Result<Self> {
        let path = path.canonicalize()?;
        let manifest = if path.is_dir() {
            path.join("Cargo.toml")
        } else {
            path
        };
        if manifest.file_name().and_then(|n| n.to_str()) != Some("Cargo.toml") {
            return Err(io::Error::other(
                "Choose a workspace directory or Cargo.toml",
            ));
        }
        Ok(Self {
            root: manifest.parent().unwrap().to_owned(),
            document: Document::open(&manifest)?,
        })
    }
}

impl Document {
    fn open(path: &Path) -> io::Result<Self> {
        let text = fs::read_to_string(path)?;
        Ok(Self {
            path: path.into(),
            saved: text.clone(),
            read_only: false,
            text,
        })
    }
    fn dirty(&self) -> bool {
        self.text != self.saved
    }
    fn save(&mut self) -> io::Result<()> {
        if self.dirty() {
            if fs::read_to_string(&self.path)? != self.saved {
                return Err(io::Error::other(
                    "The file changed on disk. Copy your edits before reloading.",
                ));
            }
            // Stage the replacement beside the file so a failed write preserves the original.
            let dest = self.path.canonicalize()?;
            let mut staged = tempfile::NamedTempFile::new_in(dest.parent().unwrap())?;
            staged
                .as_file()
                .set_permissions(fs::metadata(&dest)?.permissions())?;
            io::Write::write_all(&mut staged, self.text.as_bytes())?;
            staged.persist(dest)?;
            self.saved.clone_from(&self.text);
        }
        Ok(())
    }
}

fn check(root: &Path) -> io::Result<String> {
    let output = projects::run_tool(
        "cargo",
        root,
        &["check", "--workspace", "--offline", "--color", "never"],
    )?;
    Ok(format!(
        "cargo check · {}\n{}{}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    ))
}

enum Action {
    Create(PathBuf, String, projects::Kind),
    Open(PathBuf),
    Edit(PathBuf),
    ReadSource(PathBuf),
    Definition(PathBuf, navigation::Position),
    Close,
    Quit,
}

#[derive(Default, PartialEq)]
enum Sidebar {
    Files,
    #[default]
    Cargo,
    GitHub,
}

#[derive(Default)]
struct Editor {
    workspace: Option<Workspace>,
    projects: projects::Projects,
    chat: chat::Chat,
    code: code::CodeEditor,
    sharing: Option<mcp::Sharing>,
    sidebar: Sidebar,
    github: github::GitHub,
    inspector: inspector::Inspector,
    folder: PathBuf,
    entries: Vec<(bool, PathBuf)>,
    pending: Option<Action>,
    quitting: bool,
    report: String,
    job: Option<mpsc::Receiver<String>>,
}

impl Editor {
    fn browse(&mut self, folder: &Path) -> io::Result<()> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let ty = entry.file_type()?;
            if ty.is_dir()
                && ![".git", "target"].contains(&entry.file_name().to_string_lossy().as_ref())
            {
                entries.push((true, entry.path()));
            } else if ty.is_file() {
                entries.push((false, entry.path()));
            }
        }
        entries.sort_by(|(ad, a), (bd, b)| bd.cmp(ad).then(a.cmp(b)));
        self.folder = folder.to_owned();
        self.entries = entries;
        Ok(())
    }

    fn perform(&mut self, action: Action, ctx: &egui::Context) -> io::Result<()> {
        match action {
            Action::Create(parent, name, kind) => {
                let path = match kind.create(&parent, &name) {
                    Ok(path) => path,
                    Err(e) => {
                        self.projects.creation_error(e.to_string());
                        return Ok(());
                    }
                };
                self.projects.created_in(&parent);
                self.perform(Action::Open(path.clone()), ctx)?;
                match kind {
                    projects::Kind::Application => {
                        self.perform(Action::Edit(path.join("src/main.rs")), ctx)?
                    }
                    projects::Kind::Library => {
                        self.perform(Action::Edit(path.join("src/lib.rs")), ctx)?
                    }
                    projects::Kind::Workspace => (),
                }
            }
            Action::Open(path) => {
                let workspace = Workspace::open(&path)?;
                self.browse(&workspace.root)?;

                let project = workspace
                    .root
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy();
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!(
                    "{project} — Cratewright"
                )));
                self.workspace = Some(workspace);
                self.job = None;
                self.sharing = None;
                self.inspector = Default::default();
                self.github = Default::default();
                self.code.reset_workspace();
                self.report.clear();
            }
            Action::Definition(path, pos) => {
                let Some(w) = &self.workspace else {
                    return Ok(());
                };
                let path = path.canonicalize()?;
                if path != w.document.path {
                    let action = if path.starts_with(&w.root) {
                        Action::Edit(path)
                    } else {
                        Action::ReadSource(path)
                    };
                    self.perform(action, ctx)?;
                }
                self.code.reveal(pos);
            }
            Action::ReadSource(ref path) | Action::Edit(ref path) => {
                if let Some(workspace) = &mut self.workspace {
                    workspace.document = Document::open(path)?;
                    self.code.reset_document();
                    workspace.document.read_only = matches!(action, Action::ReadSource(_));
                }
            }
            Action::Close => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Title("Cratewright".into()));
                self.workspace = None;
                self.entries.clear();
                self.job = None;
                self.sharing = None;
                self.inspector = Default::default();
                self.github = Default::default();
                self.code.reset_workspace();
                self.report.clear();
            }
            Action::Quit => {
                self.quitting = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        Ok(())
    }

    fn apply(&mut self, action: Action, ctx: &egui::Context) {
        if let Err(e) = self.perform(action, ctx) {
            self.report = e.to_string();
        }
    }

    fn request(&mut self, action: Action, ctx: &egui::Context) {
        if self.workspace.as_ref().is_some_and(|w| w.document.dirty()) {
            self.pending = Some(action);
        } else {
            self.apply(action, ctx);
        }
    }

    fn save(&mut self) -> bool {
        if let Some(w) = &mut self.workspace
            && let Err(e) = w.document.save()
        {
            self.report = e.to_string();
            return false;
        }
        true
    }

    fn start_check(&mut self, ctx: &egui::Context) {
        if self.job.is_some() || !self.save() {
            return;
        }
        let Some(w) = &self.workspace else { return };
        let root = w.root.clone();
        let (send, receive) = mpsc::channel();
        self.job = Some(receive);
        self.report = "Running cargo check…".into();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let report = check(&root).unwrap_or_else(|e| format!("Could not run Cargo: {e}"));
            let _ = send.send(report);
            ctx.request_repaint();
        });
    }
}

impl eframe::App for Editor {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.poll_mcp(ctx);
        let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(true));
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F11)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
        }
        if ctx.input(|i| i.viewport().close_requested())
            && !self.quitting
            && self.workspace.as_ref().is_some_and(|w| w.document.dirty())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.pending = Some(Action::Quit);
        }
        if let Some(rx) = &self.job
            && let Ok(report) = rx.try_recv()
        {
            self.report = report;
            self.job = None;
        }
        let enabled = self.pending.is_none();
        if enabled && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S)) {
            self.save();
        }
        egui::TopBottomPanel::top("workspace").show(ctx, |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Agents").clicked() { self.chat.toggle(); }
                    if ui.button("Settings").clicked() {self.code.configure();}
                    if ui.button(if fullscreen { "Exit fullscreen" } else { "Fullscreen" }).on_hover_text("F11").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
                    }
                    if self.workspace.is_some(){self.projects.buttons(ui);}
                    if self.sharing.is_some() {
                        if ui.button("Copy MCP config").clicked() {
                            match std::env::current_exe() {
                                Ok(exe) => ctx.copy_text(serde_json::json!({"mcpServers":{"cratewright":{"command":exe,"args":["--mcp"]}}}).to_string()),
                                Err(e) => self.report = e.to_string(),
                            }
                        }
                        if ui.button("Stop MCP").clicked() {
                            self.sharing = None;
                        }
                    } else if self.workspace.is_some() && ui.button("Share via MCP").clicked() {
                        self.share(ctx);
                    }
                    if self.workspace.is_some() && ui.button("Close project").clicked() {
                        self.request(Action::Close, ctx);
                    }
                });
            });
        });
        self.chat.show(
            ctx,
            self.workspace.as_ref().map(|w| w.root.as_path()),
            self.sharing.is_some(),
        );
        if let Some(root) = self.workspace.as_ref().map(|w| w.root.clone()) {
            egui::SidePanel::left("files").show(ctx, |ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.sidebar, Sidebar::Files, "Files");
                        ui.selectable_value(&mut self.sidebar, Sidebar::Cargo, "Cargo");
                        ui.selectable_value(&mut self.sidebar, Sidebar::GitHub, "GitHub");
                    });
                    ui.separator();
                    if self.sidebar == Sidebar::GitHub {
                        self.github.show(ui, &root);
                        return;
                    }
                    if self.sidebar == Sidebar::Cargo {
                        if let Some(action) = self.inspector.show(ui, &root) {
                            self.request(action, ctx);
                        }
                        return;
                    }
                    ui.label(
                        self.folder
                            .strip_prefix(&root)
                            .unwrap_or(&self.folder)
                            .display()
                            .to_string(),
                    );
                    let mut folder = None;
                    if self.folder != root && ui.button("↑ Parent folder").clicked() {
                        folder = self.folder.parent().map(Path::to_owned);
                    }
                    let mut open = None;
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for (dir, path) in &self.entries {
                            let name = path.file_name().unwrap().to_string_lossy();
                            let selected = self
                                .workspace
                                .as_ref()
                                .is_some_and(|w| w.document.path == *path);
                            let label = if *dir {
                                format!("{name}/")
                            } else {
                                name.into_owned()
                            };
                            if ui.selectable_label(selected, label).clicked() {
                                if *dir {
                                    folder = Some(path.clone());
                                } else if !selected {
                                    open = Some(path.clone());
                                }
                            }
                        }
                    });
                    if let Some(path) = folder
                        && let Err(e) = self.browse(&path)
                    {
                        self.report = e.to_string();
                    }
                    if let Some(path) = open {
                        self.request(Action::Edit(path), ctx);
                    }
                });
            });
        }
        if !self.report.is_empty() {
            egui::TopBottomPanel::bottom("output")
                .resizable(true)
                .default_height(130.)
                .show(ctx, |ui| {
                    ui.heading("Output");
                    egui::ScrollArea::both().show(ui, |ui| {
                        ui.monospace(&self.report);
                    });
                });
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                let Some(w) = &self.workspace else {
                    if let Some(action) = self.projects.welcome(ui) {
                        self.request(action, ctx);
                    }
                    return;
                };
                let name = w
                    .document
                    .path
                    .strip_prefix(&w.root)
                    .unwrap_or(&w.document.path);
                let label = format!(
                    "{}{}",
                    name.display(),
                    if w.document.read_only {
                        " · read-only"
                    } else if w.document.dirty() {
                        " •"
                    } else {
                        ""
                    }
                );
                ui.horizontal(|ui| {
                    ui.strong(label);
                    if ui.button("Save").clicked() {
                        self.save();
                    }
                    if ui
                        .add_enabled(self.job.is_none(), egui::Button::new("Save & check"))
                        .clicked()
                    {
                        self.start_check(ctx);
                    }
                });
                let workspace = self.workspace.as_mut().unwrap();
                let doc = &mut workspace.document;
                ui.push_id(egui::Id::new(&doc.path), |ui| {
                    egui::ScrollArea::both().show(ui, |ui| {
                        self.code.show(ui, doc, &workspace.root);
                    });
                });
            });
        });
        if let Some((path, pos)) = self.code.destination()
            && self.pending.is_none()
        {
            if self
                .workspace
                .as_ref()
                .is_some_and(|w| w.document.path == path)
            {
                self.code.reveal(pos);
            } else {
                self.request(Action::Definition(path, pos), ctx);
            }
            ctx.request_repaint();
        }
        if let Some(error) = self.code.navigation_error() {
            self.report = error;
        }
        self.code.settings(ctx);
        if let Some(action) = self.projects.dialog(ctx) {
            self.request(action, ctx);
        }
        if self.pending.is_some() {
            egui::Modal::new("dirty".into()).show(ctx, |ui| {
                ui.heading("Save edits before leaving?");
                ui.horizontal(|ui| {
                    let save = ui.button("Save").clicked();
                    if (save && self.save()) || ui.button("Discard").clicked() {
                        let action = self.pending.take().unwrap();
                        self.apply(action, ctx);
                    } else if ui.button("Cancel").clicked() {
                        self.pending = None;
                    }
                });
            });
        }
    }
}

fn main() -> eframe::Result {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    if first.as_deref() == Some(std::ffi::OsStr::new("--mcp")) {
        if let Err(error) = mcp::relay() {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let welcome = first.as_deref() == Some(std::ffi::OsStr::new("--welcome"));
    let share = first.as_deref() == Some(std::ffi::OsStr::new("--share"));
    let path = (if share { args.next() } else { first })
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    eframe::run_native(
        "Cratewright",
        eframe::NativeOptions {
            // GNOME supplies its configured title-bar buttons to X11/XWayland clients.
            // Winit's Wayland fallback draws its own client-side controls instead.
            event_loop_builder: Some(Box::new(|builder| {
                use winit::platform::x11::EventLoopBuilderExtX11;
                let gnome = std::env::var("XDG_CURRENT_DESKTOP")
                    .unwrap_or_default()
                    .split(':')
                    .any(|s| s.eq_ignore_ascii_case("GNOME"));
                if gnome && std::env::var_os("DISPLAY").is_some_and(|s| !s.is_empty()) {
                    builder.with_x11();
                }
            })),
            viewport: egui::ViewportBuilder::default()
                .with_app_id("cratewright")
                .with_fullscreen(true)
                .with_decorations(true)
                .with_icon(
                    eframe::icon_data::from_png_bytes(include_bytes!("../assets/brand/icon.png"))
                        .expect("embedded Cratewright icon must be a valid PNG"),
                ),
            ..Default::default()
        },
        Box::new(move |cc| {
            let mut app = Editor::default();
            if !welcome && (path.is_file() || path.join("Cargo.toml").exists()) {
                app.apply(Action::Open(path), &cc.egui_ctx);
                if share && app.workspace.is_some() {
                    app.share(&cc.egui_ctx);
                }
            }
            Ok(Box::new(app))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname='fixture'\nversion='0.1.0'\nedition='2024'\n",
        )
        .unwrap();
        fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
        dir
    }

    #[test]
    fn edit_save_check_and_fix() {
        let dir = fixture();
        let ctx = egui::Context::default();
        let mut editor = Editor::default();
        editor
            .perform(Action::Open(dir.path().join("Cargo.toml")), &ctx)
            .unwrap();
        let source = dir.path().join("src/main.rs");
        editor.perform(Action::Edit(source.clone()), &ctx).unwrap();
        for (code, expected) in [
            ("fn main(){missing();}", "cannot find function"),
            ("fn main() {}", "exit status: 0"),
        ] {
            editor.workspace.as_mut().unwrap().document.text = code.into();
            editor.start_check(&ctx);
            let report = editor
                .job
                .take()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(30))
                .unwrap();
            assert!(report.contains(expected), "{report}");
            assert_eq!(fs::read_to_string(&source).unwrap(), code);
        }
    }

    #[test]
    fn conflict_preserves_both_versions() {
        let dir = fixture();
        let mut ws = Workspace::open(dir.path()).unwrap();
        ws.document.text.push_str("# editor edit");
        fs::write(&ws.document.path, "# external edit").unwrap();
        assert!(ws.document.save().is_err());
        assert!(ws.document.dirty());
        assert_eq!(
            fs::read_to_string(&ws.document.path).unwrap(),
            "# external edit"
        );
    }

    #[test]
    fn dirty_switch_requires_decision_and_late_results_expire() {
        let first = fixture();
        let second = fixture();
        let ctx = egui::Context::default();
        let mut editor = Editor::default();
        editor
            .perform(Action::Open(first.path().into()), &ctx)
            .unwrap();
        let (sender, receiver) = mpsc::channel();
        editor.job = Some(receiver);
        editor
            .workspace
            .as_mut()
            .unwrap()
            .document
            .text
            .push_str("# pending");
        editor.request(Action::Open(second.path().into()), &ctx);
        assert_eq!(editor.workspace.as_ref().unwrap().root, first.path());
        let action = editor.pending.take().unwrap();
        editor.perform(action, &ctx).unwrap();
        assert!(sender.send("stale diagnostics".into()).is_err());
        assert_eq!(editor.workspace.as_ref().unwrap().root, second.path());
        assert!(editor.report.is_empty());
    }
}
