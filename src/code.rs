use crate::{
    Document,
    navigation::{Answer, Position, Query, Worker},
};
use eframe::egui::{
    self, Color32, Key, Modifiers, TextFormat,
    text::{CCursor, CCursorRange, LayoutJob},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    env, fs, io,
    ops::Range,
    path::{Path, PathBuf},
    sync::OnceLock,
};
use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

const CAPTURES: &[&str] = &[
    "keyword",
    "function",
    "function.macro",
    "type",
    "constructor",
    "string",
    "escape",
    "comment",
    "constant",
    "attribute",
    "label",
];
const WORDS: &str = "as async await break const continue crate dyn else enum extern fn for impl in let loop match mod move mut pub ref return self Self static struct super trait type unsafe use where while true false String Vec Option Some None Result Ok Err Box println! print! format! vec! assert! assert_eq! dbg! todo! unreachable!";

#[derive(Default)]
struct Syntax {
    source: String,
    spans: Vec<(Range<usize>, Option<usize>)>,
    words: BTreeSet<String>,
}

impl Syntax {
    fn update(&mut self, source: &str) {
        if self.source == source {
            return;
        }
        self.source.clear();
        self.source.push_str(source);
        self.spans.clear();
        self.words.clear();
        static CONFIG: OnceLock<HighlightConfiguration> = OnceLock::new();
        let config = CONFIG.get_or_init(|| {
            let mut cfg = HighlightConfiguration::new(
                tree_sitter_rust::LANGUAGE.into(),
                "rust",
                tree_sitter_rust::HIGHLIGHTS_QUERY,
                "",
                "",
            )
            .expect("bundled Rust highlights");
            cfg.configure(CAPTURES);
            cfg
        });
        let mut highlighter = Highlighter::new();
        let mut stack = Vec::new();
        let events = highlighter
            .highlight(config, source.as_bytes(), None, |_| None)
            .expect("Rust highlighter initialized");
        for event in events.flatten() {
            match event {
                HighlightEvent::HighlightStart(h) => stack.push(h.0),
                HighlightEvent::HighlightEnd => {
                    stack.pop();
                }
                HighlightEvent::Source { start, end } => {
                    let style = stack.last().copied();
                    self.spans.push((start..end, style));
                    if !matches!(style, Some(5..=7)) {
                        for word in source[start..end].split(|c| !unicode_ident::is_xid_continue(c))
                        {
                            if word.starts_with(|c| c == '_' || unicode_ident::is_xid_start(c)) {
                                self.words.insert(word.to_owned());
                            }
                        }
                    }
                }
            }
        }
    }

    fn layout(&mut self, ui: &egui::Ui, source: &str, width: f32) -> std::sync::Arc<egui::Galley> {
        self.update(source);
        let mut job = LayoutJob::default();
        job.wrap.max_width = width;
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        for (span, kind) in &self.spans {
            job.append(
                &source[span.clone()],
                0.,
                TextFormat::simple(font.clone(), color(*kind, ui.visuals())),
            );
        }
        if job.sections.is_empty() {
            job.append(
                source,
                0.,
                TextFormat::simple(font, ui.visuals().text_color()),
            );
        }
        ui.fonts(|fonts| fonts.layout_job(job))
    }

    fn candidates(&self, text: &str, caret: usize, min: usize) -> Option<Menu> {
        let byte = text
            .char_indices()
            .nth(caret)
            .map_or(text.len(), |(byte, _)| byte);
        if byte > 0
            && self
                .spans
                .iter()
                .any(|(r, k)| r.contains(&(byte - 1)) && matches!(k, Some(5..=7)))
        {
            return None;
        }
        let start = text[..byte]
            .trim_end_matches(unicode_ident::is_xid_continue)
            .len();
        let prefix = &text[start..byte];
        if prefix.chars().count() < min
            || (!prefix.is_empty()
                && !prefix.starts_with(|c| c == '_' || unicode_ident::is_xid_start(c)))
        {
            return None;
        }
        let tail = &text[byte..];
        let end = byte + tail.len()
            - tail
                .trim_start_matches(unicode_ident::is_xid_continue)
                .len();
        let mut choices = BTreeSet::new();
        for word in self
            .words
            .range(prefix.to_owned()..)
            .map(String::as_str)
            .take_while(|w| w.starts_with(prefix))
            .chain(WORDS.split_whitespace().filter(|w| w.starts_with(prefix)))
        {
            if word != &text[start..end] {
                choices.insert(word);
            }
        }
        let choices: Vec<_> = choices.into_iter().take(12).map(str::to_owned).collect();
        (!choices.is_empty()).then_some(Menu {
            span: start..end,
            caret,
            choices,
            selected: 0,
        })
    }
}

fn color(kind: Option<usize>, v: &egui::Visuals) -> Color32 {
    let (dark, light) = match kind {
        Some(0) => (0xd5a3ff, 0x732ea0),
        Some(1) => (0x83caff, 0x075c96),
        Some(2 | 9) => (0xf5bd84, 0x854015),
        Some(3 | 4) => (0x73d6c6, 0x006a61),
        Some(5) => (0xadd792, 0x386922),
        Some(6 | 8) => (0xf0afbb, 0x99394e),
        Some(7) => (0xa0aca9, 0x526561),
        Some(10) => (0xe4c97a, 0x705918),
        _ => return v.text_color(),
    };
    let rgb = if v.dark_mode { dark } else { light };
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Preferences {
    automatic: bool,
    minimum: usize,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            automatic: true,
            minimum: 2,
        }
    }
}
pub(super) fn config_path(file: &str) -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
        .map(|p| p.join("cratewright").join(file))
}

pub(super) fn save_config(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(staged.as_file_mut(), value)?;
    staged.persist(path)?;
    Ok(())
}

impl Preferences {
    fn load() -> Self {
        let mut prefs: Self = config_path("editor.json")
            .and_then(|p| fs::read(p).ok())
            .and_then(|s| serde_json::from_slice(&s).ok())
            .unwrap_or_default();
        prefs.minimum = prefs.minimum.clamp(1, 6);
        prefs
    }
}

struct Menu {
    span: Range<usize>,
    caret: usize,
    choices: Vec<String>,
    selected: usize,
}

pub(super) struct CodeEditor {
    prefs: Preferences,
    settings: bool,
    error: String,
    syntax: Syntax,
    menu: Option<Menu>,
    active: egui::Id,
    navigation: Navigation,
}
#[derive(Default)]
struct Navigation {
    worker: Option<Worker>,
    pending: Option<(Query, usize, std::sync::mpsc::Receiver<io::Result<Answer>>)>,
    hover_at: Option<(usize, f64)>,
    hover_text: Option<String>,
    hover_requested: bool,
    destination: Option<(PathBuf, Position)>,
    reveal: Option<Position>,
    error: Option<String>,
}
impl Default for CodeEditor {
    fn default() -> Self {
        Self {
            prefs: Preferences::load(),
            settings: false,
            error: String::new(),
            syntax: Syntax::default(),
            menu: None,
            active: egui::Id::NULL,
            navigation: Default::default(),
        }
    }
}
impl CodeEditor {
    pub(super) fn reset_workspace(&mut self) {
        self.navigation = Default::default();
    }
    pub(super) fn reset_document(&mut self) {
        let worker = self.navigation.worker.take();
        self.navigation = Navigation {
            worker,
            ..Default::default()
        };
    }
    pub(super) fn reveal(&mut self, pos: Position) {
        self.navigation.reveal = Some(pos);
    }
    pub(super) fn destination(&mut self) -> Option<(PathBuf, Position)> {
        self.navigation.destination.take()
    }
    pub(super) fn navigation_error(&mut self) -> Option<String> {
        self.navigation.error.take()
    }
    pub(super) fn configure(&mut self) {
        self.settings = true;
        self.menu = None;
    }
    pub(super) fn settings(&mut self, ctx: &egui::Context) {
        if !self.settings {
            return;
        }
        let modal = egui::Modal::new("editor-settings".into()).show(ctx, |ui| {
            ui.heading("Editor settings");
            let auto = ui
                .checkbox(&mut self.prefs.automatic, "Show completions as I type")
                .changed();
            let count = ui
                .add_enabled(
                    self.prefs.automatic,
                    egui::Slider::new(&mut self.prefs.minimum, 1..=6).text("Minimum prefix length"),
                )
                .changed();
            ui.label("Ctrl+Space opens completions manually.");
            if auto || count {
                let saved = config_path("editor.json")
                    .ok_or_else(|| io::Error::other("No configuration directory"))
                    .and_then(|p| save_config(&p, &self.prefs));
                self.error = saved
                    .err()
                    .map(|e| format!("Could not save settings: {e}"))
                    .unwrap_or_default();
            }
            if !self.error.is_empty() {
                ui.label(&self.error);
            }
            if ui.button("Done").clicked() {
                self.settings = false;
            }
        });
        if modal.should_close() {
            self.settings = false;
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, doc: &mut Document, root: &Path) {
        let rust = doc.path.extension().is_some_and(|ext| ext == "rs");
        let id = ui.make_persistent_id(("source", &doc.path));
        let focused = ui.memory(|m| m.has_focus(id));
        let buffer_changed = self.syntax.source != doc.text;
        if id != self.active
            || self.syntax.source != doc.text
            || doc.read_only
            || self.settings
            || !ui.is_enabled()
        {
            self.menu = None;
        }
        self.active = id;
        let key = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        let manual = focused
            && rust
            && !doc.read_only
            && !self.settings
            && ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Space));
        let mut accept = false;
        if let Some(menu) = &mut self.menu
            && focused
        {
            if key(Key::Escape) {
                self.menu = None;
            } else if key(Key::ArrowDown) {
                menu.selected = (menu.selected + 1) % menu.choices.len();
            } else if key(Key::ArrowUp) {
                menu.selected = (menu.selected + menu.choices.len() - 1) % menu.choices.len();
            } else {
                accept = key(Key::Enter) || key(Key::Tab);
            }
        }
        let mut view = doc.text.as_str();
        let edit = if doc.read_only {
            egui::TextEdit::multiline(&mut view)
        } else {
            egui::TextEdit::multiline(&mut doc.text)
        };
        let edit = edit
            .id(id)
            .code_editor()
            .desired_rows(28)
            .desired_width(f32::INFINITY);
        let mut layout = |ui: &egui::Ui, s: &str, w: f32| self.syntax.layout(ui, s, w);
        let mut out = if rust {
            edit.layouter(&mut layout).show(ui)
        } else {
            edit.show(ui)
        };
        if rust && !self.settings && ui.is_enabled() {
            if buffer_changed || out.response.changed() {
                self.navigation.hover_requested = false;
                self.navigation.pending = None;
                self.navigation.hover_at = None;
                self.navigation.hover_text = None;
            }
            self.navigation.frame(ui, doc, root, &mut out);
        }
        if !rust || doc.read_only || self.settings || !ui.is_enabled() {
            return;
        }
        let Some(cursor) = out
            .cursor_range
            .or_else(|| out.state.cursor.range(&out.galley))
            .and_then(|r| r.single())
        else {
            self.menu = None;
            return;
        };
        let caret = cursor.ccursor.index;
        if self.menu.as_ref().is_some_and(|m| m.caret != caret) {
            self.menu = None;
        }
        if out.response.has_focus() && (manual || (self.prefs.automatic && out.response.changed()))
        {
            self.syntax.update(&doc.text);
            self.menu = self.syntax.candidates(
                &doc.text,
                caret,
                if manual { 0 } else { self.prefs.minimum },
            );
        }
        let Some(menu) = &mut self.menu else {
            return;
        };
        let position = out
            .galley
            .pos_from_cursor(&cursor)
            .translate(out.galley_pos.to_vec2());
        if !out.text_clip_rect.intersects(position.expand(1.)) {
            self.menu = None;
            return;
        }
        let screen = ui.ctx().screen_rect();
        let height = menu.choices.len() as f32 * ui.spacing().interact_size.y + 12.;
        let anchor = if screen.bottom() - position.bottom() < height && position.top() > height {
            egui::Align2::LEFT_BOTTOM
        } else {
            egui::Align2::LEFT_TOP
        };
        let origin = if anchor == egui::Align2::LEFT_BOTTOM {
            position.left_top()
        } else {
            position.left_bottom()
        };
        let popup = egui::Area::new(id.with("completions"))
            .pivot(anchor)
            .order(egui::Order::Foreground)
            .fixed_pos(origin)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    for (index, word) in menu.choices.iter().enumerate() {
                        if ui.selectable_label(menu.selected == index, word).clicked() {
                            menu.selected = index;
                            accept = true;
                        }
                    }
                });
            });
        if accept {
            let word = &menu.choices[menu.selected];
            let next = doc.text[..menu.span.start].chars().count() + word.chars().count();
            let mut undo = out.state.undoer();
            undo.add_undo(&(CCursorRange::one(cursor.ccursor), doc.text.clone()));
            doc.text.replace_range(menu.span.clone(), word);
            let range = CCursorRange::one(CCursor::new(next));
            undo.add_undo(&(range, doc.text.clone()));
            out.state.set_undoer(undo);
            out.state.cursor.set_char_range(Some(range));
            out.state.store(ui.ctx(), id);
            out.response.request_focus();
            self.menu = None;
            ui.ctx().request_repaint();
        } else if !out.response.has_focus() && !popup.response.contains_pointer() {
            self.menu = None;
        }
    }
}

impl Navigation {
    fn frame(
        &mut self,
        ui: &mut egui::Ui,
        doc: &Document,
        root: &Path,
        out: &mut egui::text_edit::TextEditOutput,
    ) {
        if let Some(pos) = self.reveal.take() {
            let caret = CCursor::new(pos.index(&doc.text));
            out.state
                .cursor
                .set_char_range(Some(CCursorRange::one(caret)));
            out.state.clone().store(ui.ctx(), out.response.id);
            out.response.request_focus();
            ui.scroll_to_rect(
                out.galley
                    .pos_from_ccursor(caret)
                    .translate(out.galley_pos.to_vec2()),
                Some(egui::Align::Center),
            );
        }
        let pointer = out
            .response
            .hover_pos()
            .filter(|p| out.text_clip_rect.contains(*p));
        let word = pointer.and_then(|p| {
            let index = out.galley.cursor_from_pos(p - out.galley_pos).ccursor.index;
            let mut chars = doc.text.chars();
            let mut start = 0;
            for (offset, ch) in chars.by_ref().take(index).enumerate() {
                if !unicode_ident::is_xid_continue(ch) {
                    start = offset + 1;
                }
            }
            (start < index || chars.next().is_some_and(unicode_ident::is_xid_continue))
                .then_some(start)
        });
        let now = ui.input(|i| i.time);
        if word != self.hover_at.map(|v| v.0) {
            self.hover_at = word.map(|i| (i, now));
            self.hover_text = None;
            self.hover_requested = false;
        }
        if let Some((kind, index, rx)) = &self.pending
            && let Ok(result) = rx.try_recv()
        {
            match result {
                Ok(Answer::Definition(path, pos)) => self.destination = Some((path, pos)),
                Ok(Answer::Hover(text)) if word == Some(*index) => self.hover_text = Some(text),
                Ok(Answer::Empty) if *kind == Query::Definition => {
                    self.error = Some("No definition found at the cursor.".into())
                }
                Err(e) if *kind == Query::Definition => {
                    self.error = Some(format!("Definition lookup failed: {e}"))
                }
                Err(e) if word == Some(*index) => {
                    self.hover_text = Some(format!("Rust hover unavailable: {e}"))
                }
                _ => (),
            }
            self.pending = None;
        }
        let click = ui.input(|i| i.modifiers.command) && out.response.clicked();
        let f12 =
            out.response.has_focus() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F12));
        let mut query = None;
        if click {
            query = word.map(|i| (Query::Definition, i));
        } else if f12 {
            query = out
                .state
                .cursor
                .char_range()
                .map(|r| (Query::Definition, r.primary.index));
        } else if let Some((index, since)) = self.hover_at
            && !self.hover_requested
            && self.pending.is_none()
        {
            if now - since >= 0.5 {
                self.hover_requested = true;
                query = Some((Query::Hover, index));
            } else {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs_f64(
                        (0.5 - (now - since)).max(0.001),
                    ));
            }
        }
        if let Some((kind, index)) = query {
            let worker = self
                .worker
                .get_or_insert_with(|| Worker::start(root.to_owned(), ui.ctx().clone()));
            self.pending = Some((
                kind,
                index,
                worker.query(kind, doc.path.clone(), doc.text.clone(), index),
            ));
        }
        if let Some(text) = &self.hover_text {
            out.response.clone().on_hover_ui_at_pointer(|ui| {
                ui.set_max_width(520.);
                ui.label(text);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Pos2, RawInput, Rect, Shape, vec2};
    #[test]
    fn rust_highlights_and_identifier_boundaries() {
        let mut syntax = Syntax::default();
        let text = "fn café() { let x = café(); /* café() */ let s = r#\"café()\"#; }\ncaf";
        syntax.update(text);
        let style = |offset| {
            syntax
                .spans
                .iter()
                .find(|(r, _)| r.contains(&offset))
                .unwrap()
                .1
        };
        assert_eq!(style(0), Some(0));
        assert_eq!(style(text.find("= café").unwrap() + 2), Some(1));
        assert_eq!(style(text.find("/*").unwrap() + 3), Some(7));
        assert!(
            syntax
                .candidates(
                    text,
                    text[..text.find("/*").unwrap() + 6].chars().count(),
                    1
                )
                .is_none()
        );
        let menu = syntax.candidates(text, text.chars().count(), 2).unwrap();
        assert!(menu.choices.contains(&"café".to_owned()));
        assert_eq!(&text[menu.span], "caf");
    }

    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    #[ignore = "requires rust-analyzer and rust-src"]
    fn pointer_hover_and_f12_resolve_in_the_editor() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='fixture'\nversion='0.1.0'\nedition='2024'\n",
        )
        .unwrap();
        let source = root.join("src/lib.rs");
        std::fs::write(&source,"/// Doubles the input.\npub fn twice(input:u32)->u32 { input*2 }\npub fn run(){ twice(1); }").unwrap();
        let mut doc = Document::open(&source).unwrap();
        let mut editor = CodeEditor::default();
        let ctx = Context::default();
        let frame = |editor: &mut CodeEditor, doc: &mut Document, events: Vec<Event>| {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800., 600.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| editor.show(ui, doc, root));
                },
            )
        };
        let initial = frame(&mut editor, &mut doc, vec![]);
        let point = initial
            .shapes
            .iter()
            .find_map(|s| {
                let Shape::Text(t) = &s.shape else {
                    return None;
                };
                if !t.galley.text().contains("fn run") {
                    return None;
                }
                let i = doc.text.rfind("twice").unwrap() + 2;
                Some(t.galley.pos_from_ccursor(CCursor::new(i)).center() + t.pos.to_vec2())
            })
            .unwrap();
        frame(&mut editor, &mut doc, vec![Event::PointerMoved(point)]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let frame = frame(&mut editor, &mut doc, vec![]);
            if frame.shapes.iter().any(|s|matches!(&s.shape,Shape::Text(t) if t.galley.text().contains("Doubles the input.") && !t.galley.text().contains("fn run"))){break}
            assert!(
                std::time::Instant::now() < deadline,
                "hover: {:?}",
                editor.navigation.hover_text
            );
            std::thread::sleep(std::time::Duration::from_millis(12));
        }
        for pressed in [true, false] {
            frame(
                &mut editor,
                &mut doc,
                vec![Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
        frame(&mut editor, &mut doc, vec![key(Key::F12, Modifiers::NONE)]);
        loop {
            frame(&mut editor, &mut doc, vec![]);
            if let Some((path, pos)) = editor.destination() {
                assert_eq!(path, source);
                assert_eq!(pos.index(&doc.text), doc.text.find("twice").unwrap());
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "F12: {:?}",
                editor.navigation.error
            );
            std::thread::sleep(std::time::Duration::from_millis(12));
        }
    }

    #[test]
    fn typing_manual_completion_acceptance_and_undo() {
        let ctx = Context::default();
        let mut editor = CodeEditor::default();
        editor.prefs = Preferences {
            automatic: false,
            minimum: 2,
        };
        let mut doc = Document {
            path: "test.rs".into(),
            text: String::new(),
            saved: String::new(),
            read_only: false,
        };
        let frame =
            |events: Vec<Event>, focus: bool, editor: &mut CodeEditor, doc: &mut Document| {
                ctx.run(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800., 600.))),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            if focus {
                                let id = ui.make_persistent_id(("source", &doc.path));
                                ui.memory_mut(|m| m.request_focus(id));
                            }
                            editor.show(ui, doc, Path::new("."));
                        });
                    },
                )
            };
        frame(vec![], true, &mut editor, &mut doc);
        frame(
            vec![Event::Text("pri".into())],
            false,
            &mut editor,
            &mut doc,
        );
        assert!(editor.menu.is_none());
        frame(
            vec![key(Key::Space, Modifiers::CTRL)],
            false,
            &mut editor,
            &mut doc,
        );
        assert!(editor.menu.is_some());
        frame(
            vec![key(Key::ArrowDown, Modifiers::NONE)],
            false,
            &mut editor,
            &mut doc,
        );
        frame(
            vec![key(Key::Enter, Modifiers::NONE)],
            false,
            &mut editor,
            &mut doc,
        );
        assert_eq!(doc.text, "println!");
        frame(
            vec![key(Key::Z, Modifiers::COMMAND)],
            false,
            &mut editor,
            &mut doc,
        );
        assert_eq!(doc.text, "pri");
        editor.prefs.automatic = true;
        frame(vec![Event::Text("n".into())], false, &mut editor, &mut doc);
        assert!(editor.menu.is_some());
        // Click a row in the rendered popup.
        let output = frame(vec![], false, &mut editor, &mut doc);
        let pos = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == "print!" => Some(t.pos + t.galley.size() / 2.),
                _ => None,
            })
            .unwrap();
        for pressed in [true, false] {
            frame(
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
                false,
                &mut editor,
                &mut doc,
            );
        }
        assert_eq!(doc.text, "print!");
    }

    #[test]
    fn preferences_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cratewright/editor.json");
        save_config(
            &path,
            &Preferences {
                automatic: false,
                minimum: 4,
            },
        )
        .unwrap();
        let saved: Preferences = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert!(!saved.automatic);
        assert_eq!(saved.minimum, 4);
    }
}
