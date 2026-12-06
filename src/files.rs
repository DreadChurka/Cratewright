//! Nested, expandable file listing for the workspace sidebar.

use eframe::egui;
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
};

const HIDDEN: [&str; 2] = [".git", "target"];
const INDENT: f32 = 14.;
const ARROW: f32 = 12.;

#[derive(Clone)]
struct Entry {
    dir: bool,
    path: PathBuf,
}

enum Row {
    Entry { depth: usize, entry: Entry },
    Error { depth: usize, message: String },
}

/// Directory tree rooted at the workspace. Folders load when first expanded
/// and reload each time they are reopened.
#[derive(Default)]
pub(super) struct FileTree {
    root: PathBuf,
    listings: HashMap<PathBuf, Result<Vec<Entry>, String>>,
    expanded: HashSet<PathBuf>,
}

fn list(folder: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_dir() && !HIDDEN.contains(&entry.file_name().to_string_lossy().as_ref()) {
            entries.push(Entry { dir: true, path: entry.path() });
        } else if ty.is_file() {
            entries.push(Entry { dir: false, path: entry.path() });
        }
    }
    entries.sort_by(|a, b| b.dir.cmp(&a.dir).then(a.path.cmp(&b.path)));
    Ok(entries)
}

impl FileTree {
    pub(super) fn open(root: &Path) -> io::Result<Self> {
        let entries = list(root)?;
        Ok(Self {
            root: root.to_owned(),
            listings: HashMap::from([(root.to_owned(), Ok(entries))]),
            expanded: HashSet::new(),
        })
    }

    fn toggle(&mut self, dir: &Path) {
        if !self.expanded.remove(dir) {
            self.expanded.insert(dir.to_owned());
        }
        // Drop cached listings below this folder so reopening shows fresh contents.
        self.listings.retain(|p, _| !p.starts_with(dir));
    }

    /// Flattens the visible part of the tree, reading any expanded folder not yet listed.
    fn rows(&mut self) -> Vec<Row> {
        let mut rows = Vec::new();
        let root = self.root.clone();
        self.collect(&root, 0, &mut rows);
        rows
    }

    fn collect(&mut self, dir: &Path, depth: usize, rows: &mut Vec<Row>) {
        let listing = self
            .listings
            .entry(dir.to_owned())
            .or_insert_with(|| list(dir).map_err(|e| e.to_string()))
            .clone();
        match listing {
            Err(message) => rows.push(Row::Error { depth, message }),
            Ok(entries) => {
                for entry in entries {
                    let open = entry.dir && self.expanded.contains(&entry.path);
                    let path = entry.path.clone();
                    rows.push(Row::Entry { depth, entry });
                    if open {
                        self.collect(&path, depth + 1, rows);
                    }
                }
            }
        }
    }

    /// Draws the tree and returns the file the user chose to open, if any.
    pub(super) fn show(&mut self, ui: &mut egui::Ui, current: &Path) -> Option<PathBuf> {
        let mut toggle = None;
        let mut open = None;
        let rows = self.rows();
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.;
            for row in rows {
                match row {
                    Row::Error { depth, message } => {
                        ui.horizontal(|ui| {
                            ui.add_space(depth as f32 * INDENT + ARROW + 4.);
                            ui.colored_label(ui.visuals().error_fg_color, message);
                        });
                    }
                    Row::Entry { depth, entry } => {
                        let expanded = self.expanded.contains(&entry.path);
                        let selected = entry.path == current;
                        let name = entry.path.file_name().unwrap_or_default().to_string_lossy();
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.;
                            ui.add_space(depth as f32 * INDENT);
                            let sense = if entry.dir { egui::Sense::click() } else { egui::Sense::hover() };
                            let (rect, arrow) = ui.allocate_exact_size(egui::vec2(ARROW, ARROW), sense);
                            if entry.dir {
                                arrow_icon(ui, rect, expanded, &arrow);
                            }
                            let label = ui.selectable_label(selected, name);
                            if entry.dir {
                                if arrow.clicked() || label.clicked() {
                                    toggle = Some(entry.path.clone());
                                }
                            } else if label.clicked() && !selected {
                                open = Some(entry.path.clone());
                            }
                        });
                    }
                }
            }
        });
        if let Some(dir) = toggle {
            self.toggle(&dir);
        }
        open
    }
}

/// Small filled triangle: pointing right when collapsed, down when expanded.
fn arrow_icon(ui: &egui::Ui, rect: egui::Rect, expanded: bool, response: &egui::Response) {
    let color = ui.style().interact(response).fg_stroke.color;
    let c = rect.center();
    let r = ARROW * 0.3;
    let points = if expanded {
        vec![
            egui::pos2(c.x - r, c.y - r * 0.6),
            egui::pos2(c.x + r, c.y - r * 0.6),
            egui::pos2(c.x, c.y + r * 0.8),
        ]
    } else {
        vec![
            egui::pos2(c.x - r * 0.6, c.y - r),
            egui::pos2(c.x + r * 0.8, c.y),
            egui::pos2(c.x - r * 0.6, c.y + r),
        ]
    };
    ui.painter()
        .add(egui::Shape::convex_polygon(points, color, egui::Stroke::NONE));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(tree: &mut FileTree) -> Vec<String> {
        tree.rows()
            .into_iter()
            .map(|row| match row {
                Row::Entry { depth, entry } => format!(
                    "{}{}",
                    "  ".repeat(depth),
                    entry.path.strip_prefix(&tree.root).unwrap().display()
                ),
                Row::Error { message, .. } => format!("error: {message}"),
            })
            .collect()
    }

    #[test]
    fn folders_expand_nest_and_refresh_on_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src/bin")).unwrap();
        fs::create_dir(root.join("target")).unwrap();
        fs::write(root.join("Cargo.toml"), "").unwrap();
        fs::write(root.join("src/main.rs"), "").unwrap();
        fs::write(root.join("src/bin/tool.rs"), "").unwrap();

        let mut tree = FileTree::open(root).unwrap();
        assert_eq!(names(&mut tree), ["src", "Cargo.toml"]);

        tree.toggle(&root.join("src"));
        tree.toggle(&root.join("src/bin"));
        assert_eq!(
            names(&mut tree),
            ["src", "  src/bin", "    src/bin/tool.rs", "  src/main.rs", "Cargo.toml"]
        );

        tree.toggle(&root.join("src"));
        fs::write(root.join("src/lib.rs"), "").unwrap();
        assert_eq!(names(&mut tree), ["src", "Cargo.toml"]);
        tree.toggle(&root.join("src"));
        assert_eq!(
            names(&mut tree),
            ["src", "  src/bin", "    src/bin/tool.rs", "  src/lib.rs", "  src/main.rs", "Cargo.toml"]
        );
    }
}
