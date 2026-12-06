use eframe::egui;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use url::Url;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Query {
    Hover,
    Definition,
}

pub enum Answer {
    Hover(String),
    Definition(PathBuf, Position),
    Empty,
}

#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize)]
pub struct Position {
    line: usize,
    character: usize,
}

impl Position {
    fn at(text: &str, index: usize) -> Self {
        let mut p = Self {
            line: 0,
            character: 0,
        };
        for ch in text.chars().take(index) {
            if ch == '\n' {
                p.line += 1;
                p.character = 0;
            } else {
                p.character += ch.len_utf16();
            }
        }
        p
    }
    pub fn index(self, text: &str) -> usize {
        let mut offset = 0;
        for (line, row) in text.split_inclusive('\n').enumerate() {
            if line == self.line {
                let mut units = 0;
                for ch in row.chars() {
                    if units >= self.character || ch == '\n' {
                        break;
                    }
                    units += ch.len_utf16();
                    offset += 1;
                }
                break;
            }
            offset += row.chars().count();
        }
        offset
    }
}

fn uri(path: &Path) -> io::Result<String> {
    Url::from_file_path(path)
        .map(String::from)
        .map_err(|_| io::Error::other("Invalid source path"))
}

struct Server {
    child: Child,
    input: ChildStdin,
    messages: mpsc::Receiver<Value>,
    id: u64,
    open: Option<(String, String)>,
    version: u64,
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn read_message(reader: &mut impl BufRead) -> io::Result<Value> {
    let mut length = None;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if header.trim().is_empty() {
            break;
        }
        if let Some((name, n)) = header.split_once(':')
            && name.eq_ignore_ascii_case("Content-Length")
        {
            length = n.trim().parse::<usize>().ok();
        }
    }
    let size = length
        .filter(|n| *n <= 64 * 1024 * 1024)
        .ok_or_else(|| io::Error::other("Invalid rust-analyzer message length"))?;
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}
impl Server {
    fn start(root: &Path) -> io::Result<Self> {
        let mut command = Command::new("rust-analyzer");
        if let Some(home) = std::env::var_os("HOME") {
            let bin = PathBuf::from(home).join(".cargo/bin");
            if let Some(path) = std::env::var_os("PATH") {
                let mut paths: Vec<_> = std::env::split_paths(&path).collect();
                paths.push(bin);
                if let Ok(path) = std::env::join_paths(paths) {
                    command.env("PATH", path);
                }
            }
        }
        let mut child = command
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let input = child.stdin.take().unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let (send, messages) = mpsc::channel();
        thread::spawn(move || {
            while let Ok(message) = read_message(&mut reader) {
                if send.send(message).is_err() {
                    break;
                }
            }
        });
        let mut server = Self {
            child,
            input,
            messages,
            id: 0,
            open: None,
            version: 0,
        };
        let root_uri = uri(root)?;
        server.call("initialize",json!({"processId":std::process::id(),"rootUri":root_uri,"workspaceFolders":[{"uri":root_uri,"name":"workspace"}],"capabilities":{"experimental":{"serverStatusNotification":true},"textDocument":{"hover":{"contentFormat":["plaintext"]}}},"initializationOptions":{"cargo":{"offline":true},"checkOnSave":false}}))?;
        server.notify("initialized", json!({}))?;
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let msg = server.next(deadline)?;
            if msg["method"] == "experimental/serverStatus" && msg["params"]["quiescent"] == true {
                break;
            }
        }
        Ok(server)
    }
    fn write(&mut self, msg: Value) -> io::Result<()> {
        let body = serde_json::to_vec(&msg)?;
        write!(self.input, "Content-Length: {}\r\n\r\n", body.len())?;
        self.input.write_all(&body)?;
        self.input.flush()
    }
    fn notify(&mut self, method: &str, params: Value) -> io::Result<()> {
        self.write(json!({"jsonrpc":"2.0","method":method,"params":params}))
    }
    fn next(&mut self, deadline: Instant) -> io::Result<Value> {
        let msg = self
            .messages
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(io::Error::other)?;
        if msg.get("method").is_some() && msg.get("id").is_some() {
            self.write(json!({"jsonrpc":"2.0","id":msg["id"],"error":{"code":-32601,"message":"Unsupported client request"}}))?;
        }
        Ok(msg)
    }
    fn call(&mut self, method: &str, params: Value) -> io::Result<Value> {
        self.id += 1;
        self.write(json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}))?;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let msg = self.next(deadline)?;
            if msg.get("method").is_none() && msg["id"] == self.id {
                if let Some(e) = msg.get("error") {
                    return Err(io::Error::other(e["message"].to_string()));
                }
                return Ok(msg["result"].clone());
            }
        }
    }
    fn lookup(&mut self, req: &Request) -> io::Result<Answer> {
        let uri = uri(&req.path)?;
        match &self.open {
            Some((old, text)) if old == &uri => {
                if text != &req.text {
                    self.version += 1;
                    self.notify("textDocument/didChange",json!({"textDocument":{"uri":uri,"version":self.version},"contentChanges":[{"text":req.text}]}))?;
                }
            }
            _ => {
                if let Some((old, _)) = self.open.take() {
                    self.notify("textDocument/didClose", json!({"textDocument":{"uri":old}}))?;
                }
                self.version = 1;
                self.notify("textDocument/didOpen",json!({"textDocument":{"uri":uri,"languageId":"rust","version":1,"text":req.text}}))?;
            }
        }
        self.open = Some((uri.clone(), req.text.clone()));
        let method = match req.kind {
            Query::Hover => "textDocument/hover",
            Query::Definition => "textDocument/definition",
        };
        let result = self.call(
            method,
            json!({"textDocument":{"uri":uri},"position":Position::at(&req.text,req.index)}),
        )?;
        match req.kind {
            Query::Hover => Ok(result["contents"]["value"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| Answer::Hover(s.to_owned()))
                .unwrap_or(Answer::Empty)),
            Query::Definition => {
                let loc = result.as_array().and_then(|a| a.first()).unwrap_or(&result);
                let Some(url) = loc["uri"].as_str() else {
                    return Ok(Answer::Empty);
                };
                let path = Url::parse(url)
                    .map_err(io::Error::other)?
                    .to_file_path()
                    .map_err(|_| io::Error::other("Definition is outside the filesystem"))?;
                Ok(Answer::Definition(
                    path,
                    serde_json::from_value(loc["range"]["start"].clone())?,
                ))
            }
        }
    }
}

struct Request {
    kind: Query,
    path: PathBuf,
    text: String,
    index: usize,
    reply: mpsc::Sender<io::Result<Answer>>,
}
pub struct Worker {
    send: mpsc::Sender<Request>,
}
impl Worker {
    pub fn start(root: PathBuf, ctx: egui::Context) -> Self {
        let (send, recv) = mpsc::channel::<Request>();
        thread::spawn(move || {
            let mut server = None;
            for req in recv {
                let result = (|| {
                    if server.is_none() {
                        server = Some(Server::start(&root)?);
                    }
                    server.as_mut().unwrap().lookup(&req)
                })();
                if result.is_err() {
                    server = None;
                }
                let _ = req.reply.send(result);
                ctx.request_repaint();
            }
        });
        Self { send }
    }
    pub fn query(
        &self,
        kind: Query,
        path: PathBuf,
        text: String,
        index: usize,
    ) -> mpsc::Receiver<io::Result<Answer>> {
        let (reply, recv) = mpsc::channel();
        let _ = self.send.send(Request {
            kind,
            path,
            text,
            index,
            reply,
        });
        recv
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires rust-analyzer and rust-src"]
    fn resolves_unsaved_call_and_documents_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='fixture'\nversion='0.1.0'\nedition='2024'\n",
        )
        .unwrap();
        let source = root.join("src/main.rs");
        let target = root.join("src/math.rs");
        std::fs::write(&source, "mod math; fn main() {}").unwrap();
        std::fs::write(
            &target,
            "/// Doubles the input.\npub fn twice(input: u32) -> u32 { input * 2 }",
        )
        .unwrap();
        let worker = Worker::start(root.to_owned(), egui::Context::default());
        let text = "mod math; fn main() { let _ = \"🌕\"; math::twice(2); }";
        let index = text[..text.find("twice").unwrap()].chars().count();
        let query = |kind| {
            worker
                .query(kind, source.clone(), text.into(), index)
                .recv_timeout(Duration::from_secs(155))
                .unwrap()
                .unwrap()
        };
        let Answer::Definition(path, pos) = query(Query::Definition) else {
            panic!("missing definition")
        };
        assert_eq!(path, target);
        assert_eq!((pos.line, pos.character), (1, 7));
        let Answer::Hover(doc) = query(Query::Hover) else {
            panic!("missing hover")
        };
        assert!(
            doc.contains("input: u32") && doc.contains("Doubles the input."),
            "{doc}"
        );
    }
}
