use eframe::egui;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const MAILBOX: &str = "cratewright";

fn worker<T: Send + 'static>(
    ctx: &egui::Context,
    work: impl FnOnce() -> T + Send + 'static,
) -> mpsc::Receiver<T> {
    let (tx, rx) = mpsc::channel();
    let ctx = ctx.clone();
    thread::spawn(move || {
        let _ = tx.send(work());
        ctx.request_repaint();
    });
    rx
}

fn piped(cmd: &mut Command, input: &[u8]) -> io::Result<std::process::Output> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let wrote = child.stdin.take().unwrap().write_all(input);
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        return Err(io::Error::other(format!(
            "{}: {}",
            output.status,
            detail.trim()
        )));
    }
    wrote?;
    Ok(output)
}

fn codex_turn(
    executable: &Path,
    root: &Path,
    session: Option<&str>,
    message: &str,
    shared: bool,
) -> io::Result<(String, String)> {
    let answer = tempfile::NamedTempFile::new()?;
    let mut cmd = Command::new(executable);
    cmd.current_dir(root).arg("exec");
    if session.is_some() {
        cmd.arg("resume");
    }
    if !shared {
        cmd.args(["-c", "mcp_servers.cratewright.enabled=false"]);
    }
    cmd.args(["--json", "--skip-git-repo-check", "--output-last-message"])
        .arg(answer.path());
    if let Some(id) = session {
        cmd.arg(id);
    }
    cmd.arg("-");
    let output = piped(&mut cmd, message.as_bytes())?;
    let id = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|e| e["type"] == "thread.started")
        .and_then(|e| e["thread_id"].as_str().map(str::to_owned))
        .or_else(|| session.map(str::to_owned))
        .ok_or_else(|| io::Error::other("Codex returned no conversation ID"))?;
    let reply = fs::read_to_string(answer.path())?;
    if reply.trim().is_empty() {
        return Err(io::Error::other("Codex returned an empty reply"));
    }
    Ok((id, reply))
}

fn submit(ui: &mut egui::Ui, draft: &mut String, available: bool) -> bool {
    let field = ui.add(
        egui::TextEdit::multiline(draft)
            .hint_text("Write a message…")
            .desired_rows(2)
            .desired_width(f32::INFINITY),
    );
    let shortcut = field.has_focus()
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
    let ready = available && !draft.trim().is_empty();
    ui.add_enabled(ready, egui::Button::new("Send"))
        .on_hover_text("Ctrl+Enter")
        .clicked()
        || (ready && shortcut)
}

#[derive(Default)]
struct Conversation {
    messages: Vec<(String, String)>,
    session: Option<String>,
    draft: String,
    pending: Option<mpsc::Receiver<io::Result<(String, String)>>>,
}
impl Conversation {
    fn show(&mut self, ui: &mut egui::Ui, root: &Path, shared: bool) {
        if let Some(rx) = &self.pending
            && let Ok(result) = rx.try_recv()
        {
            match result {
                Ok((id, reply)) => {
                    self.session = Some(id);
                    self.messages.push(("Codex".into(), reply));
                }
                Err(e) => {
                    if self.draft.is_empty()
                        && let Some((_, last)) = self.messages.last()
                    {
                        self.draft.clone_from(last);
                    }
                    self.messages.push(("Send failed".into(), e.to_string()));
                }
            }
            self.pending = None;
        }
        egui::ScrollArea::vertical()
            .id_salt(root)
            .max_height(240.)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for (sender, text) in &self.messages {
                    ui.strong(sender);
                    ui.label(text);
                    ui.add_space(4.);
                }
            });
        if self.pending.is_some() {
            ui.label("Waiting for Codex…");
        }
        if submit(ui, &mut self.draft, self.pending.is_none()) {
            let text = std::mem::take(&mut self.draft);
            self.messages.push(("You".into(), text.clone()));
            let session = self.session.clone();
            let root = root.to_owned();
            self.pending = Some(worker(ui.ctx(), move || {
                codex_turn(Path::new("codex"), &root, session.as_deref(), &text, shared)
            }));
        }
    }
}

#[derive(Deserialize)]
struct Message {
    sender: String,
    recipient: String,
    text: String,
}
#[derive(Deserialize)]
struct Page {
    messages: Vec<Message>,
    next_after: u64,
    has_more: bool,
}

fn bus(route: &str, body: Option<Value>) -> io::Result<Vec<u8>> {
    let socket = env::var_os("AGENT_BUS_SOCKET")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("XDG_RUNTIME_DIR").map(|dir| PathBuf::from(dir).join("agent-bus/bus.sock"))
        })
        .ok_or_else(|| {
            io::Error::other("Set AGENT_BUS_SOCKET or XDG_RUNTIME_DIR to reach the agent bus")
        })?;
    let mut cmd = Command::new("curl");
    cmd.args([
        "--disable",
        "--silent",
        "--show-error",
        "--fail-with-body",
        "--max-time",
        "5",
        "--noproxy",
        "*",
        "--unix-socket",
    ])
    .arg(socket);
    if body.is_some() {
        cmd.args([
            "-H",
            "Content-Type: application/json",
            "--data-binary",
            "@-",
        ]);
    }
    cmd.arg(format!("http://localhost/v1/{route}"));
    Ok(piped(
        &mut cmd,
        &body.map(|b| b.to_string()).unwrap_or_default().into_bytes(),
    )?
    .stdout)
}

fn page(after: u64) -> io::Result<Page> {
    let mut page: Page =
        serde_json::from_slice(&bus(&format!("feed?after={after}&limit=100"), None)?)?;
    page.messages
        .retain(|m| m.sender == MAILBOX || m.recipient == MAILBOX);
    Ok(page)
}
fn deliver(id: &str, to: &str, text: &str) -> io::Result<()> {
    bus(
        "messages",
        Some(json!({"id":id,"sender":MAILBOX,"recipient":to,"text":text,"kind":"chat"})),
    )?;
    Ok(())
}
fn valid_agent(name: &str) -> bool {
    name.len() <= 80
        && name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        && name != MAILBOX
}
#[derive(Default)]
struct Mail {
    agent: String,
    draft: String,
    history: Vec<Message>,
    after: u64,
    next_poll: Option<Instant>,
    reading: Option<mpsc::Receiver<io::Result<Page>>>,
    sending: Option<mpsc::Receiver<io::Result<()>>>,
    retry: Option<(String, String, String)>,
    read_error: Option<String>,
    send_error: Option<String>,
}
impl Mail {
    fn show(&mut self, ui: &mut egui::Ui) {
        if let Some(rx) = &self.reading
            && let Ok(result) = rx.try_recv()
        {
            let mut delay = Duration::from_secs(2);
            match result {
                Ok(p) => {
                    self.history.extend(p.messages);
                    self.after = p.next_after;
                    self.read_error = None;
                    if p.has_more {
                        delay = Duration::ZERO;
                    }
                }
                Err(e) => self.read_error = Some(e.to_string()),
            }
            self.next_poll = Some(Instant::now() + delay);
            self.reading = None;
        }
        if let Some(rx) = &self.sending
            && let Ok(result) = rx.try_recv()
        {
            match result {
                Ok(()) => {
                    self.retry = None;
                    self.draft.clear();
                    self.next_poll = None;
                    self.send_error = None;
                }
                Err(e) => self.send_error = Some(e.to_string()),
            }
            self.sending = None;
        }
        if self.reading.is_none() {
            let delay = self
                .next_poll
                .unwrap_or_else(Instant::now)
                .saturating_duration_since(Instant::now());
            if delay.is_zero() {
                let after = self.after;
                self.reading = Some(worker(ui.ctx(), move || page(after)));
            } else {
                ui.ctx().request_repaint_after(delay);
            }
        }
        ui.horizontal(|ui| {
            ui.label("To");
            ui.add_enabled(
                self.sending.is_none(),
                egui::TextEdit::singleline(&mut self.agent).hint_text("Agent mailbox, e.g. ada"),
            );
        });
        let agent = self.agent.trim();
        egui::ScrollArea::vertical()
            .id_salt(("mail", agent))
            .max_height(240.)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for m in self
                    .history
                    .iter()
                    .filter(|m| m.sender == agent || m.recipient == agent)
                {
                    ui.strong(if m.sender == MAILBOX {
                        "You"
                    } else {
                        &m.sender
                    });
                    ui.label(&m.text);
                    ui.add_space(4.);
                }
            });
        for e in [&self.read_error, &self.send_error].into_iter().flatten() {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
        if self.sending.is_some() {
            ui.label("Sending…");
        }
        let can_send = valid_agent(agent) && self.draft.chars().count() <= 4000;
        if ui
            .add_enabled_ui(self.sending.is_none(), |ui| {
                submit(ui, &mut self.draft, can_send)
            })
            .inner
        {
            let to = agent.to_owned();
            let text = self.draft.clone();
            let id = self
                .retry
                .as_ref()
                .filter(|(_, r, t)| r == &to && t == &text)
                .map(|(id, _, _)| id.clone())
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            self.retry = Some((id.clone(), to.clone(), text.clone()));
            self.send_error = None;
            self.sending = Some(worker(ui.ctx(), move || deliver(&id, &to, &text)));
        }
    }
}

#[derive(Default)]
pub(super) struct Chat {
    visible: bool,
    mail_mode: bool,
    mail: Mail,
    conversations: HashMap<PathBuf, Conversation>,
}
impl Chat {
    pub(super) fn toggle(&mut self) {
        self.visible = !self.visible;
    }
    pub(super) fn show(&mut self, ctx: &egui::Context, root: Option<&Path>, shared: bool) {
        egui::Window::new("Agents")
            .open(&mut self.visible)
            .default_width(430.)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.mail_mode, false, "Codex");
                    ui.selectable_value(&mut self.mail_mode, true, "Mailbox");
                });
                ui.separator();
                if self.mail_mode {
                    self.mail.show(ui);
                } else if let Some(root) = root {
                    self.conversations
                        .entry(root.to_owned())
                        .or_default()
                        .show(ui, root, shared);
                } else {
                    ui.label("Open a workspace to start a Codex conversation.");
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn codex_receives_literal_text_and_resumes_returned_thread() {
        let temp = tempfile::tempdir().unwrap();
        let executable = temp.path().join("codex");
        fs::write(
            &executable,
            r#"#!/bin/sh
set -eu
[ "$1" = exec ]
shift
if [ "$1" = resume ]; then
    shift
    [ "$5" = fixture-thread ]
else
    [ "$1" = -c ] && [ "$2" = mcp_servers.cratewright.enabled=false ]
    shift 2
fi
[ "$1" = --json ] && [ "$2" = --skip-git-repo-check ] && [ "$3" = --output-last-message ]
cat > "$4"
printf '%s\n' '{"type":"thread.started","thread_id":"fixture-thread"}'
"#,
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let text = "line 1\n--example `sample`";
        let (id, reply) = codex_turn(&executable, temp.path(), None, text, false).unwrap();
        assert_eq!(reply, text);
        assert_eq!(
            codex_turn(&executable, temp.path(), Some(&id), "follow-up", true).unwrap(),
            (id, "follow-up".into())
        );
    }

    #[test]
    #[ignore = "requires an isolated agent-bus broker in AGENT_BUS_SOCKET"]
    fn mailbox_round_trip() {
        let socket = env::var("CRATEWRIGHT_TEST_BUS").expect("private broker required");
        assert_eq!(env::var("AGENT_BUS_SOCKET").unwrap(), socket);
        deliver("test-1", "fixture-agent", "first line\nsecond line").unwrap();
        deliver("test-1", "fixture-agent", "first line\nsecond line").unwrap();
        bus(
            "messages",
            Some(json!({"sender":"fixture-agent","recipient":"cratewright","text":"received"})),
        )
        .unwrap();
        let p = page(0).unwrap();
        assert_eq!(p.messages.len(), 2);
        assert_eq!(p.messages[0].text, "first line\nsecond line");
        assert_eq!(p.messages[1].text, "received");
        assert!(page(p.next_after).unwrap().messages.is_empty());
    }
}
