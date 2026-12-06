//! The shared window owns the MCP service. The stdio executable only relays bytes.
use super::{Action, Editor};
use eframe::egui;
use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::wrapper::Parameters,
    model::{Implementation, ServerCapabilities, ServerConfig},
    schemars, tool, tool_handler, tool_router,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    env, fs, io,
    net::Shutdown,
    os::unix::{
        fs::MetadataExt,
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    sync::mpsc,
    thread,
};
use tokio::{runtime::Runtime, sync::oneshot};

fn endpoint() -> io::Result<PathBuf> {
    let dir = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| {
            io::Error::other("XDG_RUNTIME_DIR must point to your private session directory")
        })?;
    let meta = fs::metadata(&dir)?;
    if !dir.is_absolute()
        || !meta.is_dir()
        || meta.mode() & 0o077 != 0
        || meta.uid() != fs::metadata("/proc/self")?.uid()
    {
        return Err(io::Error::other(
            "MCP requires an owner-only session directory",
        ));
    }
    Ok(dir.join("cratewright-mcp.sock"))
}

fn forward(mut input: impl io::Read, mut output: impl io::Write) -> io::Result<()> {
    let mut buffer = [0; 8192];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            return Ok(());
        }
        output.write_all(&buffer[..n])?;
        output.flush()?;
    }
}

pub(super) fn relay() -> io::Result<()> {
    let mut socket = UnixStream::connect(endpoint()?).map_err(|e| {
        io::Error::other(format!("Enable Share via MCP in a Cratewright window: {e}"))
    })?;
    let mut input = socket.try_clone()?;
    thread::spawn(move || {
        let _ = forward(io::stdin().lock(), &mut input);
        let _ = input.shutdown(Shutdown::Write);
    });
    forward(&mut socket, io::stdout().lock())
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct OpenFile {
    /// UTF-8 text file path relative to the shared workspace.
    path: PathBuf,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReplaceBuffer {
    /// Exact active document path returned by read_editor.
    path: PathBuf,
    /// Entire previous buffer, including final newline. Concurrent edits cause a conflict.
    expected_text: String,
    /// Entire replacement buffer. The user can review and save it in the IDE.
    text: String,
}

enum Operation {
    Read,
    Open(OpenFile),
    Replace(ReplaceBuffer),
}
type Reply = Result<String, String>;
struct Request {
    operation: Operation,
    reply: oneshot::Sender<Reply>,
}

impl Operation {
    fn apply(self, editor: &mut Editor, ctx: &egui::Context) -> Reply {
        let w = editor.workspace.as_mut().ok_or("No shared workspace")?;
        match self {
            Self::Read => Ok(json!({"workspace":w.root, "path":w.document.path,"text":w.document.text,
                "dirty":w.document.dirty(),"read_only":w.document.read_only,"output":editor.report,"checking":editor.job.is_some()}).to_string()),
            Self::Open(file) => {
                if editor.pending.is_some() {return Err("Resolve the open editor dialog first".into());}
                if file.path.is_absolute() {return Err("Supply a workspace-relative path".into());}
                let path=w.root.join(file.path).canonicalize().map_err(|e| e.to_string())?;
                if !path.starts_with(&w.root) || !path.is_file() {return Err("Choose a regular file inside the shared workspace".into());}
                if w.document.path != path {
                    if w.document.dirty() {return Err("Save or discard the current edits in the IDE before switching files".into());}
                    editor.perform(Action::Edit(path),ctx).map_err(|e| e.to_string())?;
                }
                Ok("File is active in Cratewright".into())
            }
            Self::Replace(edit) => {
                if editor.pending.is_some() || w.document.read_only {return Err("The active document cannot be edited right now".into());}
                if w.document.path != edit.path || w.document.text != edit.expected_text {
                    return Err("The active file or buffer changed. Read the editor again.".into());
                }
                w.document.text = edit.text;
                Ok("Updated the visible editor buffer. Changes can be saved in Cratewright.".into())
            }
        }
    }
}

#[derive(Clone)]
struct Tools {
    tx: mpsc::SyncSender<Request>,
    ctx: egui::Context,
}
impl Tools {
    async fn dispatch(&self, operation: Operation) -> Reply {
        let (reply, rx) = oneshot::channel();
        self.tx
            .try_send(Request { operation, reply })
            .map_err(|_| "Editor unavailable or busy")?;
        self.ctx.request_repaint();
        rx.await.map_err(|_| "Window stopped sharing")?
    }
}

#[tool_router]
impl Tools {
    #[tool(
        description = "Read the live active document, including unsaved edits, workspace path and latest Cargo output."
    )]
    async fn read_editor(&self) -> Reply {
        self.dispatch(Operation::Read).await
    }

    #[tool(
        description = "Activate a UTF-8 file in the shared workspace. Preserves unsaved changes."
    )]
    async fn open_file(&self, Parameters(file): Parameters<OpenFile>) -> Reply {
        self.dispatch(Operation::Open(file)).await
    }

    #[tool(
        description = "Replace the active unsaved buffer if its path and complete previous text still match read_editor."
    )]
    async fn replace_buffer(&self, Parameters(edit): Parameters<ReplaceBuffer>) -> Reply {
        self.dispatch(Operation::Replace(edit)).await
    }
}

#[tool_handler]
impl ServerHandler for Tools {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new("Cratewright", env!("CARGO_PKG_VERSION")),
        )
    }
}

pub(super) struct Sharing {
    _runtime: Runtime,
    _lock: fs::File,
    path: PathBuf,
    requests: mpsc::Receiver<Request>,
}
impl Sharing {
    pub(super) fn start(ctx: &egui::Context) -> io::Result<Self> {
        let path = endpoint()?;
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_extension("lock"))?;
        lock.try_lock()
            .map_err(|_| io::Error::other("Another Cratewright window is sharing via MCP"))?;
        // Exclusive lock also permits recovery after an unclean previous exit.
        match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => (),
        }
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let listener = {
            let _enter = runtime.enter();
            tokio::net::UnixListener::from_std(listener)?
        };
        let (tx, requests) = mpsc::sync_channel(32);
        let tools = Tools {
            tx,
            ctx: ctx.clone(),
        };
        runtime.spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let tools = tools.clone();
                tokio::spawn(async move {
                    if let Ok(service) = tools.serve(socket.into_split()).await {
                        let _ = service.waiting().await;
                    }
                });
            }
        });
        Ok(Self {
            _runtime: runtime,
            _lock: lock,
            path,
            requests,
        })
    }
}
impl Drop for Sharing {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl Editor {
    pub(super) fn poll_mcp(&mut self, ctx: &egui::Context) {
        while let Some(request) = self
            .sharing
            .as_ref()
            .and_then(|s| s.requests.try_recv().ok())
        {
            if !request.reply.is_closed() {
                let _ = request.reply.send(request.operation.apply(self, ctx));
            }
        }
    }
    pub(super) fn share(&mut self, ctx: &egui::Context) {
        match Sharing::start(ctx) {
            Ok(s) => self.sharing = Some(s),
            Err(e) => self.report = e.to_string(),
        }
    }
}
