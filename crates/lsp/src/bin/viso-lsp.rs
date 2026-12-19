//! The `viso-lsp` stdio language server: a synchronous `Content-Length`-framed
//! JSON-RPC loop over stdin/stdout.
//!
//! This is the thin transport at the very top of the crate's two-layer design. It
//! owns no analysis logic and **no async runtime**: a reader thread frames the
//! messages off stdin, and the loop hands each to
//! [`Server::handle`](viso_lsp::server::Server::handle), writes the reply and any
//! diagnostics, and repeats until the client sends `exit`. Every real decision
//! lives in the engine below it; a frontend tool adapts a protocol, it does not
//! host an executor.
//!
//! Each `didChange` carries the whole text and compiles it, which can take longer
//! than a keystroke on a large file. A `didChange` that the next waiting message
//! replaces (another `didChange` of the same document) is dropped, so the server
//! catches up with fast typing instead of compiling every text in between.

use std::collections::VecDeque;
use std::io::{self, BufReader, BufWriter};
use std::process::ExitCode;
use std::sync::mpsc;

use viso_lsp::rpc::{self, Json};
use viso_lsp::server::Server;

/// `0` once the client shut the server down and sent `exit`; `1` for an
/// `exit` without `shutdown`, an end of input before `exit`, or a broken
/// transport. `--version` prints `viso-lsp <version>` instead, for a tool
/// checking that the server matches it.
fn main() -> ExitCode {
    if std::env::args().skip(1).any(|arg| arg == "--version") {
        println!("viso-lsp {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    match serve() {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("viso-lsp: {error}");
            ExitCode::from(1)
        }
    }
}

fn serve() -> io::Result<u8> {
    let (sender, inbox) = mpsc::channel::<io::Result<Json>>();
    std::thread::spawn(move || {
        let stdin = io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        loop {
            let read = rpc::read_message(&mut reader).transpose();
            let last = !matches!(read, Some(Ok(_)));
            if let Some(read) = read
                && sender.send(read).is_err()
            {
                return;
            }
            if last {
                return;
            }
        }
    });
    let stdout = io::stdout();
    // `rpc::write_message` flushes after each message, so the client sees replies
    // immediately rather than waiting for the buffer to fill.
    let mut writer = BufWriter::new(stdout.lock());
    let mut server = Server::new();
    let mut waiting = VecDeque::new();

    // Handle messages until the stream ends or the client sends `exit`.
    loop {
        if waiting.is_empty() {
            match inbox.recv() {
                Ok(read) => waiting.push_back(read?),
                Err(_) => return Ok(1),
            }
        }
        while let Ok(read) = inbox.try_recv() {
            waiting.push_back(read?);
        }
        let Some(message) = waiting.pop_front() else {
            continue;
        };
        if waiting.front().is_some_and(|next| replaces(next, &message)) {
            continue;
        }
        let (out, should_exit) = server.handle(&message);
        if let Some(reply) = out.reply {
            rpc::write_message(&mut writer, &reply)?;
        }
        for notification in out.notifications {
            rpc::write_message(&mut writer, &notification)?;
        }
        if should_exit {
            return Ok(server.exit_code());
        }
    }
}

/// Whether `next` makes handling `message` moot: both are full-text
/// `didChange`s of one document, so `next` carries all that `message` did.
fn replaces(next: &Json, message: &Json) -> bool {
    changed_uri(message).is_some_and(|uri| changed_uri(next) == Some(uri))
}

/// The document a `didChange` names.
fn changed_uri(message: &Json) -> Option<&str> {
    if message.get("method")?.as_str()? != "textDocument/didChange" {
        return None;
    }
    message
        .get("params")?
        .get("textDocument")?
        .get("uri")?
        .as_str()
}

#[cfg(test)]
mod tests {
    use super::*;
    use viso_lsp::rpc::json::parse;

    fn change(uri: &str) -> Json {
        parse(&format!(
            r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"{uri}","version":2}},"contentChanges":[{{"text":"x"}}]}}}}"#
        ))
        .expect("json")
    }

    #[test]
    fn a_change_of_the_same_document_replaces_the_one_before() {
        assert!(replaces(&change("file:///a.vs"), &change("file:///a.vs")));
        assert!(!replaces(&change("file:///b.vs"), &change("file:///a.vs")));
        let request = parse(
            r#"{"jsonrpc":"2.0","id":3,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///a.vs"},"position":{"line":0,"character":0}}}"#,
        )
        .expect("json");
        assert!(!replaces(&request, &change("file:///a.vs")));
        assert!(!replaces(&change("file:///a.vs"), &request));
    }
}
