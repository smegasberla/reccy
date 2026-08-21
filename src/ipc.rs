//! ipc.rs — unix-socket control channel (status / save / quit / pause / reload).

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{Sender, SyncSender};
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub enum Req {
    Ping,
    Status,
    Save,
    Quit,
    Pause,
    Reload,
}

impl Req {
    pub fn parse(s: &str) -> Option<Req> {
        Some(match s.trim() {
            "PING" => Req::Ping,
            "STATUS" => Req::Status,
            "SAVE" => Req::Save,
            "QUIT" => Req::Quit,
            "PAUSE" => Req::Pause,
            "RELOAD" => Req::Reload,
            _ => return None,
        })
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Req::Ping => "PING",
            Req::Status => "STATUS",
            Req::Save => "SAVE",
            Req::Quit => "QUIT",
            Req::Pause => "PAUSE",
            Req::Reload => "RELOAD",
        }
    }
}

pub type Reply = SyncSender<Result<String, String>>;

extern "C" {
    fn getuid() -> u32;
}

pub fn socket_path() -> PathBuf {
    match std::env::var("XDG_RUNTIME_DIR") {
        Ok(dir) if !dir.is_empty() => PathBuf::from(dir).join("reccy.sock"),
        _ => PathBuf::from(format!("/tmp/reccy-{}.sock", unsafe { getuid() })),
    }
}

/// Bind the socket and spawn the accept loop. Requests are forwarded to
/// `tx` together with a one-shot reply channel.
pub fn serve(path: PathBuf, tx: Sender<(Req, Reply)>) -> Result<(), String> {
    let _ = std::fs::remove_file(&path);
    let listener =
        UnixListener::bind(&path).map_err(|e| format!("cannot bind {}: {e}", path.display()))?;
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            handle_conn(stream, &tx);
        }
    });
    Ok(())
}

fn handle_conn(stream: UnixStream, tx: &Sender<(Req, Reply)>) {
    let mut writer = match stream.try_clone() {
        Ok(w) => w,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let Some(req) = Req::parse(&line) else {
        let _ = writer.write_all(b"ERR\nunknown command\n");
        return;
    };
    let (rtx, rrx) = std::sync::mpsc::sync_channel::<Result<String, String>>(1);
    if tx.send((req, rtx)).is_err() {
        return;
    }
    match rrx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(payload)) => {
            let _ = writer.write_all(format!("OK\n{payload}\n").as_bytes());
        }
        Ok(Err(msg)) => {
            let _ = writer.write_all(format!("ERR\n{msg}\n").as_bytes());
        }
        Err(_) => {
            let _ = writer.write_all(b"ERR\ndaemon did not answer in time\n");
        }
    }
}

#[derive(Debug)]
pub enum IpcError {
    NotRunning(String),
    Failed(String),
}

impl IpcError {
    pub fn message(&self) -> &str {
        match self {
            IpcError::NotRunning(m) | IpcError::Failed(m) => m,
        }
    }
    pub fn not_running(&self) -> bool {
        matches!(self, IpcError::NotRunning(_))
    }
}

fn connect() -> Result<UnixStream, IpcError> {
    UnixStream::connect(socket_path()).map_err(|_| {
        IpcError::NotRunning("no reccy daemon is listening on its control socket".to_string())
    })
}

/// Send a request to the daemon and return its reply payload.
pub fn call(req: Req) -> Result<String, IpcError> {
    let mut s = connect()?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(15)));
    s.write_all(format!("{}\n", req.as_str()).as_bytes())
        .map_err(|e| IpcError::Failed(e.to_string()))?;
    let mut resp = String::new();
    BufReader::new(s)
        .read_to_string(&mut resp)
        .map_err(|e| IpcError::Failed(e.to_string()))?;
    let mut lines = resp.lines();
    match lines.next() {
        Some("OK") => Ok(lines.collect::<Vec<_>>().join("\n")),
        Some("ERR") => Err(IpcError::Failed(lines.collect::<Vec<_>>().join("\n"))),
        _ => Err(IpcError::Failed(format!("malformed response: {resp:?}"))),
    }
}
