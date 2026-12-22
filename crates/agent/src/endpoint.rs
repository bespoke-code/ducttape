//! The window's side of the socket: each connection is one tool call, with one
//! JSON line in and one out.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use stitch_application::RollApi;

use crate::{reply, tools, VERSION};

/// Longest call. The arguments are names, numbers and paths.
const MAX_CALL: u64 = 1 << 20;
/// How long a connection has to send its call.
const CALL_TIME: Duration = Duration::from_secs(5);
/// Pause after a failed connection, for example with too many open files.
const RETRY_PAUSE: Duration = Duration::from_millis(200);

/// Answers tool calls from `listener` until the process ends.
pub fn serve(listener: UnixListener, api: Arc<dyn RollApi>) {
    let accept = move || {
        for connection in listener.incoming() {
            let connection = match connection {
                Ok(connection) => connection,
                Err(error) => {
                    log::warn!("agent connection: {error}");
                    std::thread::sleep(RETRY_PAUSE);
                    continue;
                }
            };
            let api = api.clone();
            let answer = move || {
                if let Err(error) = answer(connection, api.as_ref()) {
                    log::debug!("agent call: {error}");
                }
            };
            if let Err(error) = std::thread::Builder::new()
                .name("agent-call".to_owned())
                .spawn(answer)
            {
                log::warn!("agent call: {error}");
            }
        }
    };
    if let Err(error) = std::thread::Builder::new()
        .name("agent-socket".to_owned())
        .spawn(accept)
    {
        log::warn!("agents cannot connect: {error}");
    }
}

fn answer(mut connection: UnixStream, api: &dyn RollApi) -> io::Result<()> {
    connection.set_read_timeout(Some(CALL_TIME))?;
    let mut line = String::new();
    BufReader::new((&connection).take(MAX_CALL)).read_line(&mut line)?;
    // Another window looks if this one is alive.
    if line.is_empty() {
        return Ok(());
    }
    let mut result = call(&line, api).to_string();
    result.push('\n');
    connection.write_all(result.as_bytes())
}

fn call(line: &str, api: &dyn RollApi) -> Value {
    let Ok(mut call) = serde_json::from_str::<Value>(line) else {
        return reply::failure("the call is not JSON");
    };
    if call["version"] != VERSION {
        return reply::failure(
            "ducttape was updated. Ask the user to restart ducttape and this agent.",
        );
    }
    let tool = call["tool"].as_str().unwrap_or_default().to_owned();
    match tools::request(&tool, call["arguments"].take()) {
        Ok(request) => reply::result(api.call(request)),
        Err(message) => reply::failure(&message),
    }
}

/// The bridge's side of [`answer`].
pub(crate) fn ask(mut connection: UnixStream, tool: &str, arguments: Value) -> io::Result<Value> {
    let mut line = json!({"version": VERSION, "tool": tool, "arguments": arguments}).to_string();
    line.push('\n');
    connection.write_all(line.as_bytes())?;
    let mut answer = String::new();
    BufReader::new(connection).read_line(&mut answer)?;
    Ok(serde_json::from_str(&answer)?)
}
