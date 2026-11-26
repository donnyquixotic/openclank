//! The MCP servers in your own configuration. A program is started in its
//! own process group, or on Windows its own job, and spoken to over its
//! standard input and output, one JSON-RPC message a line. A server at an
//! address gets each message as its own POST, on a small runtime of its
//! own, and a stop closes the request. A server answering
//! `server/discover` speaks the current protocol, every request carrying
//! its version; any other answer falls back to the `initialize` handshake
//! of earlier versions, and to the session it names. Only tools are used.
//! When the session ends, each program's input closes, and its group gets
//! an interrupt, then a kill 50 ms later, as a stopped command does; on
//! Windows its job ends 50 ms later.

use oclank_tui::McpStart;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use oclank_core::provider::ToolSpec;
use oclank_core::record::JsonObject;
use oclank_core::redact::{MIN_KEY_BYTES, Redactor};
use oclank_core::tools::Stop;
use oclank_core::tools::mcp::{McpError, McpResult, McpServers, PREFIX};
use oclank_providers::Proxy;
use oclank_providers::mcp_http::McpHttp;
use serde_json::{Value, json};
use tokio::runtime::{Handle, Runtime};
use tokio_util::sync::CancellationToken;

use crate::config::{HttpServer, McpServer, Transport};

mod content;

/// How long a server has to start and list its tools (Codex's default).
const STARTUP: Duration = Duration::from_secs(10);

/// How long a stopped server has between its input closing and the kill.
const GRACE: Duration = Duration::from_millis(50);

/// How often a waiting request checks its stop.
const POLL: Duration = Duration::from_millis(20);

/// The protocol version asked for first.
const CURRENT: &str = "2026-07-28";

/// The earlier versions the handshake takes, the one it asks for first.
const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// The servers a session started, with the tools each offers.
pub(crate) struct Servers {
    running: Vec<Running>,
    /// What the start found of each server configured, by name.
    found: Vec<(String, McpStart)>,
}

impl Servers {
    /// What the start found of each server configured, by name.
    pub(crate) fn found(&self) -> Vec<(String, McpStart)> {
        self.found.clone()
    }
}

/// One started server and its tools, by the names the session offers.
struct Running {
    client: Client,
    /// Under the offered name, then the server's own.
    tools: Vec<(ToolSpec, String)>,
}

/// Starts the servers that start in `workspace`, and returns them with a
/// line for each one that couldn't start and each pair of tools left out
/// for sharing a name. Servers start in parallel.
pub(crate) fn start(
    servers: &BTreeMap<String, McpServer>,
    workspace: &Path,
    excluded: &[String],
    proxy: &Proxy,
    redactor: &Redactor,
) -> (Servers, Vec<String>) {
    let started: Vec<_> = thread::scope(|scope| {
        let handles: Vec<_> = servers
            .iter()
            .filter(|(_, server)| starts_in(server, workspace))
            .map(|(name, server)| {
                scope.spawn(move || {
                    (
                        name,
                        Client::start(name, server, workspace, excluded, (proxy, redactor)),
                    )
                })
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|handle| handle.join().ok())
            .collect()
    });
    let mut problems = Vec::new();
    let mut running = Vec::new();
    let mut found: BTreeMap<&str, McpStart> = servers
        .keys()
        .map(|name| (name.as_str(), McpStart::NotHere))
        .collect();
    for (name, started) in started {
        match started {
            Ok((client, listed)) => {
                let tools = offered(name, servers[name].enabled_tools.as_deref(), listed);
                running.push((name.as_str(), Running { client, tools }));
            }
            Err(why) => {
                // A server's error can quote what it was sent.
                let why = redactor.redact(&why).into_owned();
                problems.push(format!("MCP server `{name}` didn't start: {why}"));
                found.insert(name, McpStart::Failed(why));
            }
        }
    }
    let (names, mut running): (Vec<&str>, Vec<Running>) = running.into_iter().unzip();
    problems.extend(leave_out_shared_names(&mut running));
    for (name, server) in names.into_iter().zip(&running) {
        found.insert(name, McpStart::Started(server.tools.len()));
    }
    let found = found
        .into_iter()
        .map(|(name, found)| (name.to_owned(), found))
        .collect();
    (Servers { running, found }, problems)
}

/// What `doctor` says of each server in `workspace`: the tools it offers,
/// or that its folders leave it out here, or why it didn't start.
pub(crate) fn status(
    servers: &BTreeMap<String, McpServer>,
    workspace: &Path,
    proxy: &Proxy,
    redactor: &Redactor,
) -> Vec<(String, Result<String, String>)> {
    servers
        .iter()
        .map(|(name, server)| {
            let said = if starts_in(server, workspace) {
                Client::start(name, server, workspace, &[], (proxy, redactor)).map(
                    |(_client, listed)| {
                        let tools: Vec<String> =
                            offered(name, server.enabled_tools.as_deref(), listed)
                                .into_iter()
                                .map(|(tool, _)| tool.name)
                                .collect();
                        format!("{} tools: {}", tools.len(), tools.join(", "))
                    },
                )
            } else {
                Ok("not started here: outside its folders".to_owned())
            };
            (name.clone(), said)
        })
        .collect()
}

/// Whether `server` starts in `workspace`: always without `folders`, and
/// otherwise when the workspace is one of them or inside one, links
/// resolved in both.
fn starts_in(server: &McpServer, workspace: &Path) -> bool {
    let Some(folders) = &server.folders else {
        return true;
    };
    let real = |path: &Path| fs::canonicalize(path).ok();
    let Some(workspace) = real(workspace) else {
        return false;
    };
    let home = env::home_dir();
    folders.iter().any(|folder| {
        let path = match folder.strip_prefix("~/") {
            Some(under) => home.as_ref().map(|home| home.join(under)),
            None => Some(PathBuf::from(folder)),
        };
        path.as_deref()
            .and_then(real)
            .is_some_and(|folder| workspace.starts_with(folder))
    })
}

/// `listed`'s tools under their offered names, `mcp__<server>__<tool>`,
/// only those `enabled` names when it is set, with each one's own name.
fn offered(
    server: &str,
    enabled: Option<&[String]>,
    listed: Vec<ToolSpec>,
) -> Vec<(ToolSpec, String)> {
    listed
        .into_iter()
        .filter(|tool| enabled.is_none_or(|enabled| enabled.contains(&tool.name)))
        .map(|mut tool| {
            let name = format!("{PREFIX}{server}__{}", plain(&tool.name));
            let own = std::mem::replace(&mut tool.name, name);
            (tool, own)
        })
        .collect()
}

/// A tool's `name` with every character outside `[A-Za-z0-9_-]` made `_`;
/// a server's name has only those already.
fn plain(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Leaves out every tool whose offered name another tool shares, so a call
/// or a rule can't reach the wrong one, and says which.
fn leave_out_shared_names(running: &mut [Running]) -> Vec<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (tool, _) in running.iter().flat_map(|server| &server.tools) {
        *counts.entry(tool.name.clone()).or_default() += 1;
    }
    let shared: Vec<String> = counts
        .into_iter()
        .filter(|(_, count)| *count > 1)
        .map(|(name, _)| name)
        .collect();
    for server in running.iter_mut() {
        server
            .tools
            .retain(|(tool, _)| !shared.contains(&tool.name));
    }
    let mut shared = shared;
    shared.sort();
    shared
        .into_iter()
        .map(|name| format!("MCP tools left out: more than one is named `{name}`"))
        .collect()
}

impl McpServers for Servers {
    fn tools(&self) -> Vec<ToolSpec> {
        self.running
            .iter()
            .filter(|server| server.client.alive())
            .flat_map(|server| server.tools.iter().map(|(tool, _)| tool.clone()))
            .collect()
    }

    fn call(&self, name: &str, args: &JsonObject, stop: &Stop) -> Result<McpResult, McpError> {
        let (server, own) = self
            .running
            .iter()
            .find_map(|server| {
                let (_, own) = server.tools.iter().find(|(tool, _)| tool.name == name)?;
                Some((server, own))
            })
            .ok_or_else(|| McpError::Failed(format!("no server offers `{name}`")))?;
        let result = server.client.request(
            "tools/call",
            json!({ "name": own, "arguments": args }),
            stop,
        )?;
        Ok(content::result(&result))
    }
}

/// A started server, how it is reached, and the protocol it was agreed on.
struct Client {
    link: Link,
    next_id: AtomicU64,
    /// The protocol version agreed on; requests carry it.
    version: Mutex<&'static str>,
}

/// How a started server's messages travel.
enum Link {
    Program(Program),
    Http(Http),
}

/// A program started for the session: its process, its input, and the
/// requests waiting for its answers.
struct Program {
    child: Mutex<Process>,
    /// Lines for the thread that writes the server's input, so a server
    /// that stops reading never blocks a request; `None` once closed.
    input: Mutex<Option<Sender<String>>>,
    waiting: Arc<Mutex<HashMap<u64, Sender<Answer>>>>,
}

/// A server at an address, posted to on a runtime of its own.
struct Http {
    server: Arc<McpHttp>,
    handle: Handle,
    /// `None` only once dropped.
    runtime: Option<Runtime>,
    /// The session a server on the earlier protocol named, which later
    /// messages carry.
    session: Mutex<Option<String>>,
}

/// A server's answer to one request.
type Answer = Result<Value, String>;

impl Client {
    /// Starts `server`, agrees on a protocol and lists its tools, all within
    /// [`STARTUP`]; a server at an address is reached through the proxy,
    /// with only the tokens the redactor holds.
    fn start(
        name: &str,
        server: &McpServer,
        workspace: &Path,
        excluded: &[String],
        (proxy, redactor): (&Proxy, &Redactor),
    ) -> Result<(Self, Vec<ToolSpec>), String> {
        let link = match &server.transport {
            Transport::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                let mut program = Command::new(command);
                program
                    .args(args)
                    .current_dir(cwd.as_deref().unwrap_or(workspace))
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null());
                for variable in excluded {
                    program.env_remove(variable);
                }
                for (variable, value) in env {
                    program.env(variable, expand(value));
                }
                Link::Program(
                    Program::start(name, program)
                        .map_err(|error| format!("`{command}`: {error}"))?,
                )
            }
            Transport::Http(server) => Link::Http(Http::new(name, server, proxy, redactor)?),
        };
        let client = Self {
            link,
            next_id: AtomicU64::new(1),
            version: Mutex::new(CURRENT),
        };
        let stop = Stop::new(CancellationToken::new(), Instant::now() + STARTUP);
        let failed = |error: McpError| match error {
            McpError::Stopped(_) => format!("no answer within {} seconds", STARTUP.as_secs()),
            McpError::Failed(why) => why,
        };
        client.agree(&stop).map_err(failed)?;
        let tools = client.list(&stop).map_err(failed)?;
        Ok((client, tools))
    }

    /// Asks for the current protocol, and falls back to the handshake when
    /// the server answers with anything but the protocol's discovery.
    fn agree(&self, stop: &Stop) -> Result<(), McpError> {
        if let Ok(found) = self.request("server/discover", json!({}), stop)
            && found["supportedVersions"]
                .as_array()
                .is_some_and(|versions| versions.iter().any(|version| version == CURRENT))
        {
            return Ok(());
        }
        stop.check().map_err(McpError::Stopped)?;
        *lock(&self.version) = LEGACY[0];
        let agreed = self.request(
            "initialize",
            json!({
                "protocolVersion": LEGACY[0],
                "capabilities": {},
                "clientInfo": client_info(),
            }),
            stop,
        )?;
        let chosen = agreed["protocolVersion"].as_str().unwrap_or_default();
        *lock(&self.version) = LEGACY
            .into_iter()
            .find(|version| *version == chosen)
            .ok_or_else(|| {
                McpError::Failed(format!(
                    "the server speaks protocol version `{chosen}`, which OpenClank doesn't"
                ))
            })?;
        self.link.notify(
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            self.version(),
            stop,
        )
    }

    /// Every tool the server lists, page by page.
    fn list(&self, stop: &Stop) -> Result<Vec<ToolSpec>, McpError> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = cursor.map_or_else(|| json!({}), |cursor| json!({ "cursor": cursor }));
            let page = self.request("tools/list", params, stop)?;
            for tool in page["tools"].as_array().into_iter().flatten() {
                let (Some(name), Some(parameters)) =
                    (tool["name"].as_str(), tool["inputSchema"].as_object())
                else {
                    continue;
                };
                tools.push(ToolSpec {
                    name: name.to_owned(),
                    description: tool["description"].as_str().unwrap_or_default().to_owned(),
                    parameters: parameters.clone(),
                });
            }
            match page["nextCursor"].as_str() {
                Some(next) => cursor = Some(next.to_owned()),
                None => return Ok(tools),
            }
        }
    }

    /// The protocol version requests name.
    fn version(&self) -> &'static str {
        *lock(&self.version)
    }

    /// Sends `method` with `params` and waits for its answer until `stop`
    /// fires, when the server is told the request is cancelled.
    fn request(&self, method: &str, mut params: Value, stop: &Stop) -> Result<Value, McpError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        if self.version() == CURRENT
            && let Some(params) = params.as_object_mut()
        {
            params.insert(
                "_meta".to_owned(),
                json!({
                    "io.modelcontextprotocol/protocolVersion": CURRENT,
                    "io.modelcontextprotocol/clientCapabilities": {},
                    "io.modelcontextprotocol/clientInfo": client_info(),
                }),
            );
        }
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let waited = self.link.exchange(id, &message, self.version(), stop);
        if matches!(waited, Err(McpError::Stopped(_))) {
            // A late answer finds nothing waiting, and is dropped.
            self.link.cancel(
                &json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/cancelled",
                    "params": { "requestId": id, "reason": "The user or the call's timeout stopped it." },
                }),
                self.version(),
            );
        }
        waited
    }

    /// Whether the server can still answer: a program still running, or
    /// any server at an address.
    fn alive(&self) -> bool {
        match &self.link {
            Link::Program(program) => program.alive(),
            Link::Http(_) => true,
        }
    }
}

impl Link {
    /// Sends `message`, the request `id`, as `version` names, and waits for
    /// its answer until `stop` fires.
    fn exchange(
        &self,
        id: u64,
        message: &Value,
        version: &str,
        stop: &Stop,
    ) -> Result<Value, McpError> {
        match self {
            Self::Program(program) => program.exchange(id, message, stop),
            Self::Http(http) => http.exchange(message, version, stop),
        }
    }

    /// Sends the notification `message`, waiting until `stop` for a
    /// server at an address to take it.
    fn notify(&self, message: &Value, version: &str, stop: &Stop) -> Result<(), McpError> {
        match self {
            Self::Program(program) => program.send(message),
            Self::Http(http) => http.exchange(message, version, stop).map(drop),
        }
    }

    /// Sends the notification `message` without waiting for it.
    fn cancel(&self, message: &Value, version: &str) {
        match self {
            Self::Program(program) => drop(program.send(message)),
            Self::Http(http) => http.send_later(message, version),
        }
    }
}

impl Program {
    /// Starts `program` in its own group or job, with the threads that
    /// write its input and read its answers.
    fn start(name: &str, program: Command) -> std::io::Result<Self> {
        let (child, input, output) = spawn(program)?;
        let program = Self {
            child: Mutex::new(child),
            input: Mutex::new(input.map(|input| write(name, input))),
            waiting: Arc::default(),
        };
        if let Some(output) = output {
            program.read(name, BufReader::new(output));
        }
        Ok(program)
    }

    /// Sends the request `id` and waits for its answer until `stop` fires
    /// or the server exits.
    fn exchange(&self, id: u64, message: &Value, stop: &Stop) -> Result<Value, McpError> {
        let (answered, answer) = mpsc::channel();
        lock(&self.waiting).insert(id, answered);
        let waited = self.send(message).and_then(|()| {
            loop {
                if let Err(stopped) = stop.check() {
                    break Err(McpError::Stopped(stopped));
                }
                match answer.recv_timeout(POLL) {
                    Ok(Ok(result)) => break Ok(result),
                    Ok(Err(error)) => break Err(McpError::Failed(error)),
                    // A child it left can hold its output open after it exits.
                    Err(RecvTimeoutError::Timeout) if self.alive() => {}
                    Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                        break Err(McpError::Failed("the server exited".to_owned()));
                    }
                }
            }
        });
        lock(&self.waiting).remove(&id);
        waited
    }
    /// Queues `message` as one line for the server's input.
    fn send(&self, message: &Value) -> Result<(), McpError> {
        let gone = || McpError::Failed("the server exited".to_owned());
        lock(&self.input)
            .as_ref()
            .ok_or_else(gone)?
            .send(format!("{message}\n"))
            .map_err(|_| gone())
    }

    /// Reads the server's messages on a thread of its own, passing each
    /// answer to the request waiting for it, until the server closes its
    /// output, which fails whatever is still waiting.
    fn read(&self, name: &str, output: BufReader<ChildStdout>) {
        let waiting = Arc::clone(&self.waiting);
        // Without the thread no answer arrives, and every request fails.
        let _ = thread::Builder::new()
            .name(format!("mcp-{name}"))
            .spawn(move || {
                for line in output.lines() {
                    let Ok(line) = line else { break };
                    if let Ok(message) = serde_json::from_str::<Value>(&line)
                        && let Some((id, answer)) = answer(&message)
                        && let Some(waiter) = lock(&waiting).remove(&id)
                    {
                        waiter.send(answer).ok();
                    }
                }
                lock(&waiting).clear();
            });
    }

    /// Whether the server's process is still running.
    fn alive(&self) -> bool {
        matches!(lock(&self.child).try_wait(), Ok(None))
    }
}

impl Drop for Program {
    /// Closes the server's input, then ends it [`GRACE`] later.
    fn drop(&mut self) {
        lock(&self.input).take();
        end(&mut lock(&self.child));
    }
}

impl Http {
    /// A client for `server`, its headers read from your environment.
    fn new(
        name: &str,
        server: &HttpServer,
        proxy: &Proxy,
        redactor: &Redactor,
    ) -> Result<Self, String> {
        let headers = headers(server, |variable| env::var(variable).ok(), redactor)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name(format!("mcp-{name}"))
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        let server =
            McpHttp::new(server.url.clone(), &headers, proxy).map_err(|error| error.to_string())?;
        Ok(Self {
            server: Arc::new(server),
            handle: runtime.handle().clone(),
            runtime: Some(runtime),
            session: Mutex::default(),
        })
    }

    /// Posts `message` as `version` names, and waits until `stop` for its
    /// answer, or for a notification to be taken; a stop closes the
    /// request.
    fn exchange(&self, message: &Value, version: &str, stop: &Stop) -> Result<Value, McpError> {
        let headers = self.headers(message, version);
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let deadline = tokio::time::Instant::from_std(stop.deadline());
        let posted = self.handle.block_on(async {
            let post = self.server.post(message, &headers);
            tokio::time::timeout_at(deadline, stop.cancel().run_until_cancelled(post)).await
        });
        let Ok(Some(posted)) = posted else {
            return Err(stop
                .check()
                .err()
                .map_or_else(|| McpError::Failed("stopped".to_owned()), McpError::Stopped));
        };
        let reply = posted.map_err(|error| McpError::Failed(error.to_string()))?;
        if let Some(session) = reply.session {
            *lock(&self.session) = Some(session);
        }
        match reply.message.as_ref().map(answer) {
            None => Ok(Value::Null),
            Some(Some((_, answer))) => answer.map_err(McpError::Failed),
            Some(None) => Err(McpError::Failed(
                "the server's answer isn't a response".to_owned(),
            )),
        }
    }

    /// Posts the notification `message` without waiting for it.
    fn send_later(&self, message: &Value, version: &str) {
        let server = Arc::clone(&self.server);
        let message = message.clone();
        let headers = self.headers(&message, version);
        self.handle.spawn(async move {
            let headers: Vec<(&str, &str)> = headers
                .iter()
                .map(|(name, value)| (*name, value.as_str()))
                .collect();
            server.post(&message, &headers).await.ok();
        });
    }

    /// The headers `message` travels with, as the protocol `version` asks:
    /// its version, method and tool, and the session once named.
    fn headers(&self, message: &Value, version: &str) -> Vec<(&'static str, String)> {
        let method = message["method"].as_str().unwrap_or_default();
        let mut headers = vec![
            ("mcp-protocol-version", version.to_owned()),
            ("mcp-method", method.to_owned()),
        ];
        if method == "tools/call"
            && let Some(tool) = message["params"]["name"].as_str()
        {
            headers.push(("mcp-name", tool.to_owned()));
        }
        if let Some(session) = lock(&self.session).clone() {
            headers.push(("mcp-session-id", session));
        }
        headers
    }
}

impl Drop for Http {
    /// Ends the runtime without waiting, which is allowed anywhere, even on
    /// another runtime's thread.
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// The headers every request to `server` carries, each variable's value
/// as `read` gives it: the fixed ones, the token as `Authorization:
/// Bearer`, then those read whole from a variable. A value `redactor`
/// doesn't hold, which [`register_tokens`] couldn't give it, isn't sent.
fn headers(
    server: &HttpServer,
    read: impl Fn(&str) -> Option<String>,
    redactor: &Redactor,
) -> Result<Vec<(String, String)>, String> {
    let value = |variable: &str| {
        let value = read(variable).ok_or_else(|| format!("`{variable}` isn't set"))?;
        if redactor.redact(&value) == value {
            let length = if value.len() < MIN_KEY_BYTES {
                "too short"
            } else {
                "too long"
            };
            return Err(format!(
                "the value of `{variable}` is {length} to keep out of the transcript"
            ));
        }
        Ok(value)
    };
    let mut headers: Vec<(String, String)> = server
        .http_headers
        .iter()
        .map(|(header, value)| (header.clone(), value.clone()))
        .collect();
    if let Some(variable) = &server.bearer_token_env_var {
        headers.push((
            "Authorization".to_owned(),
            format!("Bearer {}", value(variable)?),
        ));
    }
    for (header, variable) in &server.env_http_headers {
        headers.push((header.clone(), value(variable)?));
    }
    Ok(headers)
}

/// Gives `redactor` the value `read` gives of each variable a server at an
/// address sends, so no output shows it; one it can't hold, such as a
/// value too short, is left out, and its server doesn't start.
pub(crate) fn register_tokens(
    servers: &BTreeMap<String, McpServer>,
    read: impl Fn(&str) -> Option<String>,
    redactor: &mut Redactor,
) {
    for server in servers.values() {
        if let Transport::Http(server) = &server.transport {
            for value in server.variables().filter_map(&read) {
                // Refused, it stays out, and `headers` won't send it.
                redactor.add_key(&value).ok();
            }
        }
    }
}

/// A started server's process.
#[cfg(unix)]
type Process = std::process::Child;

/// A started server's process, in its own job.
#[cfg(windows)]
type Process = Box<dyn process_wrap::std::ChildWrapper>;

/// Starts `command` in its own process group, with its input and output.
#[cfg(unix)]
fn spawn(
    mut command: Command,
) -> std::io::Result<(Process, Option<ChildStdin>, Option<ChildStdout>)> {
    use std::os::unix::process::CommandExt as _;
    let mut child = command.process_group(0).spawn()?;
    let (input, output) = (child.stdin.take(), child.stdout.take());
    Ok((child, input, output))
}

/// Starts `command` in its own job, with its input and output.
#[cfg(windows)]
fn spawn(command: Command) -> std::io::Result<(Process, Option<ChildStdin>, Option<ChildStdout>)> {
    use process_wrap::std::{CommandWrap, JobObject};
    let mut child = CommandWrap::from(command).wrap(JobObject).spawn()?;
    let (input, output) = (child.stdin().take(), child.stdout().take());
    Ok((child, input, output))
}

/// Interrupts the server's group, kills it [`GRACE`] later and reaps it.
#[cfg(unix)]
fn end(child: &mut Process) {
    use rustix::process::{Pid, Signal, kill_process_group};
    if let Some(group) = Pid::from_raw(i32::try_from(child.id()).unwrap_or(0)) {
        kill_process_group(group, Signal::INT).ok();
        thread::sleep(GRACE);
        kill_process_group(group, Signal::KILL).ok();
    }
    child.wait().ok();
}

/// Ends everything in the server's job [`GRACE`] after its input closed,
/// and waits for the server: waiting through the job could block on job
/// notifications already taken.
#[cfg(windows)]
fn end(child: &mut Process) {
    thread::sleep(GRACE);
    if child.start_kill().is_ok() {
        while matches!(child.try_wait(), Ok(None)) {
            thread::sleep(POLL);
        }
    }
}

/// Starts the thread that writes the lines it is sent to `input`, until the
/// sender is dropped or the server stops taking them.
fn write(name: &str, mut input: ChildStdin) -> Sender<String> {
    let (lines, queued) = mpsc::channel::<String>();
    // Without the thread every send fails, as if the server had exited.
    let _ = thread::Builder::new()
        .name(format!("mcp-{name}-input"))
        .spawn(move || {
            for line in queued {
                if input.write_all(line.as_bytes()).is_err() {
                    break;
                }
            }
        });
    lines
}

/// The request a response answers, and its result or error; `None` for a
/// message that isn't a response.
fn answer(message: &Value) -> Option<(u64, Answer)> {
    let id = message["id"].as_u64()?;
    let answer = match (message.get("result"), message.get("error")) {
        (Some(result), _) => Ok(result.clone()),
        (None, Some(error)) => Err(error["message"]
            .as_str()
            .unwrap_or("the server answered with an error")
            .to_owned()),
        (None, None) => return None,
    };
    Some((id, answer))
}

fn client_info() -> Value {
    json!({ "name": "oclank", "version": env!("CARGO_PKG_VERSION") })
}

/// `value` with each `${VAR}` replaced by the variable's value, or by
/// nothing when it isn't set.
fn expand(value: &str) -> String {
    let mut expanded = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        let Some(end) = rest[start..].find('}') else {
            break;
        };
        expanded.push_str(&rest[..start]);
        let variable = &rest[start + 2..start + end];
        expanded.push_str(&env::var(variable).unwrap_or_default());
        rest = &rest[start + end + 1..];
    }
    expanded.push_str(rest);
    expanded
}

/// A lock that a panic elsewhere didn't spoil.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests;
