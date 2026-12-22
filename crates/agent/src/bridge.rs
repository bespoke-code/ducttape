//! The MCP server that an agent starts: JSON-RPC on standard input and output.
//! It answers the protocol itself and passes tool calls to the open window.
//!
//! It speaks the revision without a handshake and the older ones with
//! `initialize`, because agents of both kinds are in use.

use std::collections::HashSet;
use std::io::{self, BufRead, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::{json, Value};

use crate::{endpoint, reply, tools, VERSION};

const JSON_RPC: &str = "2.0";
/// The revision where each request carries its version.
const CURRENT: &str = "2026-07-28";
/// Revisions with a handshake, newest first.
const WITH_HANDSHAKE: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const UNKNOWN_METHOD: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const UNSUPPORTED_VERSION: i64 = -32022;

const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER_KEY: &str = "io.modelcontextprotocol/serverInfo";

/// The tools change only with the version of the app.
const LIST_LIFETIME_MS: u64 = 3_600_000;

type Connect = Arc<dyn Fn() -> io::Result<UnixStream> + Send + Sync>;

struct Failure {
    code: i64,
    message: String,
    data: Option<Value>,
}

fn failure(code: i64, message: impl Into<String>) -> Failure {
    Failure {
        code,
        message: message.into(),
        data: None,
    }
}

/// Serves one agent until `input` ends. `connect` opens the socket of the
/// window; it can fail now and work at the next call.
pub fn run_bridge(
    input: impl BufRead,
    output: impl Write + Send + 'static,
    connect: impl Fn() -> io::Result<UnixStream> + Send + Sync + 'static,
) -> io::Result<()> {
    let outlet = Outlet(Arc::new(Mutex::new(Shared {
        output,
        open: HashSet::new(),
    })));
    let connect: Connect = Arc::new(connect);
    let mut handshake = false;
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            outlet.send(&error(
                Value::Null,
                failure(PARSE_ERROR, "the message is not JSON"),
            ))?;
            continue;
        };
        receive(message, &mut handshake, &outlet, &connect)?;
    }
    Ok(())
}

fn receive<W: Write + Send + 'static>(
    mut message: Value,
    handshake: &mut bool,
    outlet: &Outlet<W>,
    connect: &Connect,
) -> io::Result<()> {
    let params = message["params"].take();
    let Some(method) = message["method"].as_str() else {
        // A response needs no answer: this server asks nothing.
        if message.get("result").is_some() || message.get("error").is_some() {
            return Ok(());
        }
        let problem = failure(INVALID_REQUEST, "the message has no method");
        return outlet.send(&error(Value::Null, problem));
    };
    let Some(id) = message.get("id").cloned() else {
        if method == "notifications/cancelled" {
            outlet.lock().open.remove(&params["requestId"].to_string());
        }
        return Ok(());
    };
    if !(id.is_string() || id.is_i64() || id.is_u64()) {
        let problem = failure(INVALID_REQUEST, "the id must be a text or a whole number");
        return outlet.send(&error(Value::Null, problem));
    }

    let current = match era(method, &params, *handshake) {
        Ok(current) => current,
        Err(problem) => return outlet.send(&error(id, problem)),
    };
    if method == "tools/call" {
        return match tool_call(params) {
            Ok((tool, arguments)) => {
                call_window(id, tool, arguments, current, outlet, connect);
                Ok(())
            }
            Err(problem) => outlet.send(&error(id, problem)),
        };
    }
    let answer = match method {
        "initialize" => {
            *handshake = true;
            Ok(initialize(&params))
        }
        "ping" => Ok(json!({})),
        "server/discover" => Ok(json!({
            "supportedVersions": supported_versions(),
            "capabilities": {"tools": {}},
            "instructions": tools::INSTRUCTIONS,
            "ttlMs": LIST_LIFETIME_MS,
            "cacheScope": "public",
        })),
        "tools/list" => {
            let mut list = json!({"tools": tools::definitions()});
            if current {
                list["ttlMs"] = json!(LIST_LIFETIME_MS);
                list["cacheScope"] = json!("public");
            }
            Ok(list)
        }
        _ => Err(failure(
            UNKNOWN_METHOD,
            format!("there is no method {method:?}"),
        )),
    };
    outlet.send(&match answer {
        Ok(result) => success(id, result, current),
        Err(problem) => error(id, problem),
    })
}

/// True for a request of the current revision, false for one after a
/// handshake.
fn era(method: &str, params: &Value, handshake: bool) -> Result<bool, Failure> {
    if method == "initialize" {
        return Ok(false);
    }
    let meta = &params["_meta"];
    match meta[VERSION_KEY].as_str() {
        Some(CURRENT) if meta[CAPABILITIES_KEY].is_object() => Ok(true),
        Some(CURRENT) => Err(failure(
            INVALID_PARAMS,
            format!("_meta has no {CAPABILITIES_KEY}"),
        )),
        Some(requested) => Err(Failure {
            data: Some(json!({"supported": supported_versions(), "requested": requested})),
            ..failure(UNSUPPORTED_VERSION, "Unsupported protocol version")
        }),
        None if handshake || method == "ping" => Ok(false),
        None => Err(failure(
            INVALID_PARAMS,
            format!("_meta has no {VERSION_KEY}"),
        )),
    }
}

fn supported_versions() -> Vec<&'static str> {
    std::iter::once(CURRENT).chain(WITH_HANDSHAKE).collect()
}

fn initialize(params: &Value) -> Value {
    let requested = params["protocolVersion"].as_str().unwrap_or_default();
    let version = WITH_HANDSHAKE
        .into_iter()
        .find(|version| *version == requested)
        .unwrap_or(WITH_HANDSHAKE[0]);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {}},
        "serverInfo": server(),
        "instructions": tools::INSTRUCTIONS,
    })
}

fn server() -> Value {
    json!({"name": "ducttape", "version": VERSION})
}

fn tool_call(mut params: Value) -> Result<(String, Value), Failure> {
    let tool = params["name"].as_str().unwrap_or_default().to_owned();
    if !tools::definitions()
        .iter()
        .any(|known| known["name"] == *tool)
    {
        return Err(failure(
            INVALID_PARAMS,
            format!("there is no tool {tool:?}"),
        ));
    }
    Ok((tool, params["arguments"].take()))
}

/// Asks the window on its own thread, so other requests go on.
fn call_window<W: Write + Send + 'static>(
    id: Value,
    tool: String,
    arguments: Value,
    current: bool,
    outlet: &Outlet<W>,
    connect: &Connect,
) {
    let key = id.to_string();
    outlet.lock().open.insert(key.clone());
    let (outlet, connect) = (outlet.clone(), connect.clone());
    std::thread::spawn(move || {
        let result = match connect() {
            Ok(connection) => endpoint::ask(connection, &tool, arguments).unwrap_or_else(|error| {
                log::warn!("{tool}: {error}");
                reply::failure("ducttape closed during this call. Ask the user to open it.")
            }),
            Err(error) => {
                log::info!("{tool}: {error}");
                reply::failure("ducttape is not running. Ask the user to open it.")
            }
        };
        let mut shared = outlet.lock();
        // A cancelled request gets no answer.
        if shared.open.remove(&key) {
            if let Err(error) = shared.write(&success(id, result, current)) {
                log::warn!("{tool}: {error}");
            }
        }
    });
}

fn success(id: Value, mut result: Value, current: bool) -> Value {
    if current {
        result["resultType"] = json!("complete");
        result["_meta"] = json!({SERVER_KEY: server()});
    }
    json!({"jsonrpc": JSON_RPC, "id": id, "result": result})
}

fn error(id: Value, failure: Failure) -> Value {
    let mut error = json!({"code": failure.code, "message": failure.message});
    if let Some(data) = failure.data {
        error["data"] = data;
    }
    json!({"jsonrpc": JSON_RPC, "id": id, "error": error})
}

struct Shared<W> {
    output: W,
    /// Tool calls that were not answered or cancelled.
    open: HashSet<String>,
}

impl<W: Write> Shared<W> {
    fn write(&mut self, message: &Value) -> io::Result<()> {
        let mut line = message.to_string();
        line.push('\n');
        self.output.write_all(line.as_bytes())?;
        self.output.flush()
    }
}

struct Outlet<W>(Arc<Mutex<Shared<W>>>);

impl<W> Clone for Outlet<W> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<W: Write> Outlet<W> {
    fn lock(&self) -> MutexGuard<'_, Shared<W>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, message: &Value) -> io::Result<()> {
        self.lock().write(message)
    }
}

#[cfg(test)]
mod tests {
    use std::io::BufReader;
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::time::Duration;

    use stitch_application::{Refusal, RollApi, RollReply, RollRequest};

    use super::*;
    use crate::serve;

    /// An agent at the two pipes of a bridge.
    struct Client {
        input: UnixStream,
        output: BufReader<UnixStream>,
        bridge: std::thread::JoinHandle<io::Result<()>>,
    }

    impl Client {
        fn new(socket: &Path) -> Self {
            let (input, stdin) = UnixStream::pair().unwrap();
            let (output, stdout) = UnixStream::pair().unwrap();
            output
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let socket = PathBuf::from(socket);
            let connect = move || UnixStream::connect(&socket);
            Self {
                input,
                output: BufReader::new(output),
                bridge: std::thread::spawn(move || {
                    run_bridge(BufReader::new(stdin), stdout, connect)
                }),
            }
        }

        fn send(&mut self, message: &str) {
            writeln!(self.input, "{message}").unwrap();
        }

        fn receive(&mut self) -> Value {
            let mut line = String::new();
            self.output.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        }

        /// A request of the current revision.
        fn ask(&mut self, id: u64, method: &str, mut params: Value) -> Value {
            params["_meta"] = json!({VERSION_KEY: CURRENT, CAPABILITIES_KEY: {}});
            self.send(
                &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
                    .to_string(),
            );
            self.receive()
        }

        fn call(&mut self, id: u64, tool: &str, arguments: Value) -> Value {
            let answer = self.ask(
                id,
                "tools/call",
                json!({"name": tool, "arguments": arguments}),
            );
            assert_eq!(answer["id"], id);
            answer["result"].clone()
        }
    }

    /// Gives each request to the test and refuses it.
    struct Window {
        requests: Mutex<Sender<RollRequest>>,
        /// Holds back the answer to an import.
        import: Mutex<Receiver<()>>,
    }

    impl RollApi for Window {
        fn call(&self, request: RollRequest) -> Result<RollReply, Refusal> {
            let import = matches!(request, RollRequest::Import { .. });
            self.requests.lock().unwrap().send(request).unwrap();
            if import {
                let _ = self.import.lock().unwrap().recv();
            }
            Err(Refusal::Paused)
        }
    }

    fn open_window(socket: &Path) -> (Receiver<RollRequest>, Sender<()>) {
        let (sender, requests) = mpsc::channel();
        let (release, import) = mpsc::channel();
        let window = Window {
            requests: Mutex::new(sender),
            import: Mutex::new(import),
        };
        serve(UnixListener::bind(socket).unwrap(), Arc::new(window));
        (requests, release)
    }

    #[test]
    fn a_current_agent_discovers_the_server_and_lists_its_tools() {
        let mut client = Client::new(Path::new("/nowhere"));
        let found = client.ask(1, "server/discover", json!({}));
        assert_eq!(found["result"]["resultType"], "complete");
        assert_eq!(found["result"]["supportedVersions"][0], CURRENT);
        assert_eq!(
            found["result"]["_meta"][SERVER_KEY]["name"],
            json!("ducttape")
        );
        let list = client.ask(2, "tools/list", json!({}));
        assert_eq!(
            list["result"]["tools"].as_array().unwrap().len(),
            tools::definitions().len()
        );
        assert_eq!(list["result"]["cacheScope"], "public");
    }

    #[test]
    fn an_older_agent_shakes_hands_first() {
        let mut client = Client::new(Path::new("/nowhere"));
        let ask = |client: &mut Client, method: &str, params: Value| {
            let request = json!({"jsonrpc": "2.0", "id": "a", "method": method, "params": params});
            client.send(&request.to_string());
            client.receive()
        };
        let early = ask(&mut client, "tools/list", json!({}));
        assert_eq!(early["error"]["code"], INVALID_PARAMS);

        let hello = json!({"protocolVersion": "2025-06-18", "capabilities": {}});
        let answer = ask(&mut client, "initialize", hello);
        assert_eq!(answer["result"]["protocolVersion"], "2025-06-18");
        client.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
        let list = ask(&mut client, "tools/list", json!({}));
        assert!(list["result"]["tools"].is_array());
        assert!(list["result"].get("resultType").is_none());

        let unknown = json!({"protocolVersion": "1999-01-01"});
        let answer = ask(&mut client, "initialize", unknown);
        assert_eq!(answer["result"]["protocolVersion"], WITH_HANDSHAKE[0]);
        assert_eq!(ask(&mut client, "ping", Value::Null)["result"], json!({}));
    }

    #[test]
    fn wrong_messages_get_the_error_of_the_protocol() {
        let mut client = Client::new(Path::new("/nowhere"));
        let version = |version: &str| {
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list",
                   "params": {"_meta": {VERSION_KEY: version}}})
            .to_string()
        };
        for (message, code) in [
            ("{".to_owned(), PARSE_ERROR),
            (r#"{"jsonrpc":"2.0","id":1}"#.to_owned(), INVALID_REQUEST),
            (
                r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#.to_owned(),
                INVALID_REQUEST,
            ),
            (version("2030-01-01"), UNSUPPORTED_VERSION),
            (version(CURRENT), INVALID_PARAMS),
        ] {
            client.send(&message);
            assert_eq!(client.receive()["error"]["code"], code, "{message}");
        }
        let missing = client.ask(2, "resources/list", json!({}));
        assert_eq!(missing["error"]["code"], UNKNOWN_METHOD);
        let missing = client.ask(3, "tools/call", json!({"name": "arrange"}));
        assert_eq!(missing["error"]["code"], INVALID_PARAMS);
    }

    #[test]
    fn a_window_that_opens_later_gets_the_next_call() {
        let folder = tempfile::tempdir().unwrap();
        let socket = folder.path().join("agent.sock");
        let mut client = Client::new(&socket);
        let absent = client.call(1, "get_roll", json!({}));
        assert_eq!(absent["isError"], true);

        let (requests, _release) = open_window(&socket);
        let paused = client.call(2, "get_roll", json!({"wait": true}));
        assert_eq!(paused["isError"], true);
        assert_eq!(
            paused["content"][0]["text"],
            json!(Refusal::Paused.to_string())
        );
        assert_eq!(
            requests.try_iter().collect::<Vec<_>>(),
            [RollRequest::State { wait: true }]
        );
        // Wrong arguments do not reach the roll.
        assert_eq!(
            client.call(3, "get_roll", json!({"wait": 1}))["isError"],
            true
        );
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn a_cancelled_call_gets_no_answer_and_blocks_no_other() {
        let folder = tempfile::tempdir().unwrap();
        let socket = folder.path().join("agent.sock");
        let (requests, release) = open_window(&socket);
        let mut client = Client::new(&socket);
        client.send(
            &json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {
                "name": "import_scans", "arguments": {"paths": ["/scans"]},
                "_meta": {VERSION_KEY: CURRENT, CAPABILITIES_KEY: {}},
            }})
            .to_string(),
        );
        requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(client.ask(8, "ping", json!({}))["id"], 8);
        client.send(
            r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":7}}"#,
        );
        assert_eq!(client.ask(9, "ping", json!({}))["id"], 9);
        release.send(()).unwrap();
        // `call` checks that the next answer is not the cancelled one.
        client.call(10, "get_roll", json!({}));
        client.call(11, "get_roll", json!({}));
    }

    #[test]
    fn a_window_of_another_version_asks_for_a_restart() {
        let folder = tempfile::tempdir().unwrap();
        let socket = folder.path().join("agent.sock");
        let (requests, _release) = open_window(&socket);
        let mut connection = UnixStream::connect(&socket).unwrap();
        writeln!(connection, r#"{{"version":"0.0.0","tool":"get_roll"}}"#).unwrap();
        let mut answer = String::new();
        BufReader::new(connection).read_line(&mut answer).unwrap();
        let answer: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(answer["isError"], true);
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn a_window_that_closes_during_a_call_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        let socket = folder.path().join("agent.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        std::thread::spawn(move || drop(listener.accept()));
        let mut client = Client::new(&socket);
        assert_eq!(client.call(1, "get_roll", json!({}))["isError"], true);
    }

    #[test]
    fn the_bridge_ends_with_its_input() {
        let client = Client::new(Path::new("/nowhere"));
        drop(client.input);
        client.bridge.join().unwrap().unwrap();
    }
}
