use super::Action;
use eframe::egui;
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

#[derive(Deserialize)]
struct Metadata {
    workspace_root: PathBuf,
    workspace_members: HashSet<String>,
    packages: Vec<Package>,
    resolve: Resolution,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    version: String,
    manifest_path: PathBuf,
    source: Option<String>,
    targets: Vec<Target>,
}

impl Package {
    fn open(&self, path: &Path) -> Action {
        if self.source.is_some() {
            Action::ReadSource(path.to_owned())
        } else {
            Action::Edit(path.to_owned())
        }
    }
}

#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
}

#[derive(Deserialize)]
struct Resolution {
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    features: Vec<String>,
}

struct Model {
    metadata: Metadata,
    features: HashMap<String, Vec<String>>,
    toolchain: String,
}

fn run(root: &Path, tool: &str, args: &[&str]) -> Result<String, String> {
    let output = super::projects::run_tool(tool, root, args)
        .map_err(|e| format!("Could not start {tool}: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "{tool} exited with {}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout).map_err(|e| e.to_string())
}

impl Model {
    fn load(root: &Path) -> Result<Self, String> {
        let json = run(
            root,
            "cargo",
            &["metadata", "--offline", "--format-version", "1"],
        )?;
        let mut metadata: Metadata =
            serde_json::from_str(&json).map_err(|e| format!("Invalid Cargo metadata: {e}"))?;
        metadata
            .packages
            .sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        let features = metadata
            .resolve
            .nodes
            .drain(..)
            .map(|n| (n.id, n.features))
            .collect();
        let toolchain = ["cargo", "rustc"]
            .map(|tool| {
                run(root, tool, &["--version"])
                    .unwrap_or_else(|e| e)
                    .trim()
                    .to_owned()
            })
            .join("\n");
        Ok(Self {
            metadata,
            features,
            toolchain,
        })
    }

    fn show(&self, ui: &mut egui::Ui, filter: &str) -> Option<Action> {
        let mut open = None;
        ui.small(&self.toolchain);
        ui.small(self.metadata.workspace_root.display().to_string());
        for (members, title) in [(true, "Workspace members"), (false, "Dependencies")] {
            ui.separator();
            ui.strong(title);
            let mut found = false;
            for pkg in &self.metadata.packages {
                if self.metadata.workspace_members.contains(&pkg.id) != members {
                    continue;
                }
                let label = format!("{} {}", pkg.name, pkg.version);
                if !label.to_lowercase().contains(filter) {
                    continue;
                }
                found = true;
                egui::CollapsingHeader::new(label)
                    .id_salt(&pkg.id)
                    .show(ui, |ui| {
                        ui.small(&pkg.id);
                        let features = self
                            .features
                            .get(&pkg.id)
                            .filter(|v| !v.is_empty())
                            .map(|v| v.join(", "))
                            .unwrap_or_else(|| "none".into());
                        ui.label(format!("Active features: {features}"));
                        if ui
                            .link("Cargo.toml")
                            .on_hover_text(pkg.manifest_path.display().to_string())
                            .clicked()
                        {
                            open = Some(pkg.open(&pkg.manifest_path));
                        }
                        for t in &pkg.targets {
                            if ui
                                .link(format!("{} · {}", t.name, t.kind.join(", ")))
                                .on_hover_text(t.src_path.display().to_string())
                                .clicked()
                            {
                                open = Some(pkg.open(&t.src_path));
                            }
                        }
                    });
            }
            if !found {
                ui.weak("No matches");
            }
        }
        open
    }
}

#[derive(Default)]
pub(super) struct Inspector {
    result: Option<Result<Model, String>>,
    pending: Option<mpsc::Receiver<Result<Model, String>>>,
    filter: String,
}

impl Inspector {
    fn refresh(&mut self, root: &Path, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.result = None;
        let root = root.to_owned();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = tx.send(Model::load(&root));
            ctx.request_repaint();
        });
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, root: &Path) -> Option<Action> {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(result) => {
                    self.result = Some(result);
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.result = Some(Err("Workspace inspection was interrupted.".into()));
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Empty) => (),
            }
        }
        let refresh = ui
            .add_enabled(
                self.pending.is_none(),
                egui::Button::new("Reload from disk"),
            )
            .clicked();
        if refresh || (self.result.is_none() && self.pending.is_none()) {
            self.refresh(root, ui.ctx());
        }
        match &self.result {
            None => {
                ui.spinner();
                ui.label("Reading Cargo workspace…");
                None
            }
            Some(Err(e)) => {
                ui.label(e);
                None
            }
            Some(Ok(model)) => {
                ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Filter packages"));
                egui::ScrollArea::vertical()
                    .id_salt("cargo-packages")
                    .show(ui, |ui| model.show(ui, &self.filter.trim().to_lowercase()))
                    .inner
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn package(root: &Path, name: &str, version: &str, extra: &str) {
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/lib.rs"), "").unwrap();
        fs::write(
            root.join("Cargo.toml"),
            format!("[package]\nname='{name}'\nversion='{version}'\nedition='2024'\n{extra}"),
        )
        .unwrap();
    }

    #[test]
    fn inspect_members_path_dependency_and_two_registry_versions() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir_all(root.join(".cargo")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers=['app']\nresolver='3'",
        )
        .unwrap();
        package(
            &root.join("app"),
            "app",
            "0.1.0",
            "[dependencies]\nhelper={path='../../helper'}\nold={package='widget',version='=1.0.0',features=['extra']}\nnew={package='widget',version='=2.0.0'}",
        );
        package(&temp.path().join("helper"), "helper", "0.1.0", "");
        fs::write(
            root.join(".cargo/config.toml"),
            "[source.crates-io]\nreplace-with='fixture'\n[source.fixture]\ndirectory='vendor'",
        )
        .unwrap();
        for v in ["1.0.0", "2.0.0"] {
            let path = root.join("vendor").join(format!("widget-{v}"));
            package(&path, "widget", v, "[features]\nextra=[]");
            fs::write(
                path.join(".cargo-checksum.json"),
                r#"{"files":{},"package":null}"#,
            )
            .unwrap();
        }
        let model = Model::load(&root).unwrap();
        assert_eq!(model.metadata.packages.len(), 4);
        for p in &model.metadata.packages {
            assert_eq!(
                model.metadata.workspace_members.contains(&p.id),
                p.name == "app"
            );
            assert_eq!(
                model.features[&p.id].contains(&"extra".into()),
                p.version == "1.0.0"
            );
            assert_eq!(p.targets[0].kind, ["lib"]);
            let src = &p.targets[0].src_path;
            assert!(src.is_file());
            assert!(p.manifest_path.is_file());
            assert_eq!(
                matches!(p.open(src), Action::ReadSource(_)),
                p.name == "widget"
            );
        }
        assert!(model.toolchain.contains("rustc "));
    }

    #[test]
    fn cargo_explains_invalid_manifest() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("Cargo.toml"), "[package").unwrap();
        let error = Model::load(temp.path()).err().unwrap();
        assert!(error.contains("Cargo.toml"), "{error}");
    }
}
