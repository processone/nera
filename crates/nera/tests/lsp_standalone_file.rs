//! `nera lsp` on a module outside any project: no `nera.toml` and no `src/`.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::{json, Value};
use tower_lsp::lsp_types::Url;

struct Server {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Value>,
}

impl Server {
    fn start(folder: &Path, otp_root: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nera"))
            .arg("lsp")
            .current_dir(folder)
            .env("NERA_OTP_ROOT", otp_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (sender, messages) = mpsc::channel();
        std::thread::spawn(move || loop {
            let mut length = 0;
            loop {
                let mut line = String::new();
                if stdout.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let line = line.trim_end();
                if line.is_empty() {
                    break;
                }
                if let Some(value) = line.strip_prefix("Content-Length: ") {
                    length = value.parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            stdout.read_exact(&mut body).unwrap();
            if sender.send(serde_json::from_slice(&body).unwrap()).is_err() {
                return;
            }
        });
        let mut server = Self {
            child,
            stdin,
            messages,
        };
        server.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"processId": null, "rootUri": null, "capabilities": {}}}));
        while server.next_message()["id"] != 1 {}
        server.send(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
        server
    }

    fn send(&mut self, message: Value) {
        let body = message.to_string();
        write!(self.stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        self.stdin.flush().unwrap();
    }

    fn next_message(&self) -> Value {
        self.messages
            .recv_timeout(Duration::from_secs(60))
            .expect("the server stopped answering")
    }

    /// The next non-empty diagnostics published for `uri`, as one-based line
    /// and first message line.
    fn next_diagnostics(&self, uri: &Url) -> Vec<(u64, String)> {
        loop {
            let message = self.next_message();
            if message["method"] != "textDocument/publishDiagnostics"
                || message["params"]["uri"] != uri.as_str()
            {
                continue;
            }
            let diagnostics = message["params"]["diagnostics"].as_array().unwrap();
            if diagnostics.is_empty() {
                continue;
            }
            return diagnostics
                .iter()
                .map(|diagnostic| {
                    (
                        diagnostic["range"]["start"]["line"].as_u64().unwrap() + 1,
                        diagnostic["message"]
                            .as_str()
                            .unwrap()
                            .lines()
                            .next()
                            .unwrap()
                            .to_string(),
                    )
                })
                .collect();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A module opened alone takes the `-if(?OTP_RELEASE ...)` branch of the
/// selected OTP installation, as `nera build` does, when opened and while edited.
#[test]
fn standalone_module_uses_the_selected_otp_release() {
    let otp = tempfile::tempdir().unwrap();
    fs::create_dir(otp.path().join("lib")).unwrap();
    fs::create_dir(otp.path().join("releases")).unwrap();
    fs::write(otp.path().join("releases/start_erl.data"), "15.0 27\n").unwrap();
    let folder = tempfile::tempdir().unwrap();
    let module = folder.path().join("json_client.erl");
    let source = "-module(json_client).\n-export([codec/0]).\n-if(?OTP_RELEASE =:= 27).\n\
        codec() -> Unused = json, ok.\n-else.\ncodec() -> ?LEGACY_CODEC.\n-endif.\n";
    fs::write(&module, source).unwrap();
    let uri = Url::from_file_path(&module).unwrap();

    let mut server = Server::start(folder.path(), otp.path());
    server.send(
        json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
        "textDocument": {"uri": uri, "languageId": "erlang", "version": 1, "text": source}}}),
    );
    assert_eq!(
        server.next_diagnostics(&uri),
        [(4, "variable 'Unused' is unused".to_string())]
    );

    let edited = format!("{source}broken() -> end.\n");
    server.send(
        json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
        "textDocument": {"uri": uri, "version": 2}, "contentChanges": [{"text": edited}]}}),
    );
    assert_eq!(
        server.next_diagnostics(&uri),
        [(
            8,
            "unexpected token: expected expression, found 'end'".to_string()
        )],
    );
}
