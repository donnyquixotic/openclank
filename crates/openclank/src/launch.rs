//! What every session starts from: the session it opens, new or resumed,
//! the connection to its model, the folder's trust, the permission rules,
//! and the session in the data directory on them. `exec` and the
//! interactive session start the same way.

use std::env;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use openclank_core::agents::Agents;
use openclank_core::hooks::HookRunner;
use openclank_core::permissions::{ModeChoice, RuleFiles, Rules};
use openclank_core::provider::{Limits, ModelRefError};
use openclank_core::record::{
    Binding, Conversation, InputSource, OpenError, Opened, PermissionMode, Record, RecordBody,
    SessionId, StoreError, Writer,
};
use openclank_core::redact::Redactor;
use openclank_core::session::{EventSink, Pause, Session, SessionError, Setup};
use openclank_core::skills::{Folders, Skills};
use openclank_core::tools::FileTools;
use openclank_core::tools::command::AutoRuns;
use openclank_core::tools::mcp::McpServers;
use openclank_core::workspace::{Names, Workspace, plain};
use openclank_tui::settings::Screen;
use openclank_tui::{PathEntries, Restore, Resumable, SandboxCheck, SkillMenu};
use tokio_util::sync::CancellationToken;

use crate::config::panel::PersonalFile;
use crate::config::{self, ConfigError};
use crate::connect::{self, ConnectError, Connection};
use crate::keys::{self, KeyStore};
use crate::{models, paths};

mod interaction;
mod prompts;
pub(crate) mod trust;

pub(crate) use interaction::{left_out, say};
use prompts::PromptFile;

/// The most output a request asks for; a model that allows less, or whose
/// window holds less than four times as much, lowers it.
const MAX_OUTPUT_TOKENS: u32 = 128_000;

/// The longest a response may go silent before its request fails; a reply
/// that keeps streaming has no limit on its length in time.
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// What commands can do on this platform, as doctor says it.
#[cfg(unix)]
pub(crate) const COMMANDS: &str =
    "available; Ctrl+C and a timeout stop the command's process group";

/// What commands can do on this platform, as doctor says it.
#[cfg(windows)]
pub(crate) const COMMANDS: &str =
    "available in PowerShell; Ctrl+C and a timeout end everything the command started";

/// Why a session could not start.
#[derive(Debug, thiserror::Error)]
pub(crate) enum LaunchError {
    #[error("no data directory: set OPENCLANK_DATA_DIR")]
    NoDataDir,
    #[error(transparent)]
    Catalog(#[from] models::LoadError),
    #[error("no configuration directory: set OPENCLANK_CONFIG_DIR")]
    NoConfigDir,
    #[error("no configuration at {}", .0.display())]
    NotConfigured(PathBuf),
    #[error("no model chosen: set `model` in {}, or pass --model", .0.display())]
    NoModel(PathBuf),
    #[error("--model: {0}")]
    ModelArg(ModelRefError),
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// What is wrong with each rules file that can't be read.
    #[error("{}; nothing was started. Fix the file and run again.", .0.join("; "))]
    Rules(Vec<String>),
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[error("the working directory: {0}")]
    WorkingDir(io::Error),
    #[error(transparent)]
    Fetcher(#[from] openclank_providers::ClientError),
    #[error("{0}")]
    Auto(String),
    #[error("the working directory's path holds a configured key; nothing was started")]
    KeyInPath,
    #[error("{} is not trusted; nothing was started", plain(.0).display())]
    Untrusted(PathBuf),
    #[error("the trusted folders: {0}")]
    Trust(io::Error),
    #[error("the data directory: {0}")]
    DataDirectory(io::Error),
    #[error("no earlier session in {}", plain(.0).display())]
    NoSessionHere(PathBuf),
    #[error("That session belongs to a delegated agent; resume {0} instead.")]
    Delegated(SessionId),
    #[error(
        "session {id} belongs to {}; run openclank from there to resume it",
        plain(Path::new(workspace)).display()
    )]
    OtherWorkspace { id: SessionId, workspace: String },
    #[error(transparent)]
    Open(#[from] OpenError),
    #[error("startup output: {0}")]
    Output(io::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error("commands: {0}")]
    Commands(io::Error),
}

/// The permission modes a session can start in, as `--mode` spells them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Mode {
    Read,
    Ask,
    Allow,
    Auto,
}

impl From<Mode> for PermissionMode {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Read => Self::Read,
            Mode::Ask => Self::Ask,
            Mode::Allow => Self::Allow,
            Mode::Auto => Self::Auto,
        }
    }
}

/// What a session starts in: the mode `flag` names, or else the
/// configuration's, or else ask; auto without the sandbox when
/// `no_sandbox`, which says nothing of another mode.
pub(crate) fn mode(
    flag: Option<Mode>,
    configured: Option<ModeChoice>,
    no_sandbox: bool,
) -> ModeChoice {
    let choice = flag
        .map(|flag| PermissionMode::from(flag).into())
        .or(configured)
        .unwrap_or(ModeChoice::Mode(PermissionMode::Ask));
    if no_sandbox && choice.mode() == PermissionMode::Auto {
        ModeChoice::AutoWithoutSandbox
    } else {
        choice
    }
}

/// What opening a session another process holds does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IfHeld {
    /// Asks the holder to let go, waits [`LET_GO`] for it, then copies.
    TakeOver,
    Copy,
}

/// How long a session another process holds is waited for once asked for.
const LET_GO: Duration = Duration::from_secs(3);

/// Which session a launch opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opening {
    New,
    /// The session of this workspace used last that the user sent
    /// something in.
    Continue,
    /// A session of this workspace, by its id.
    Resume(SessionId),
}

/// Where a session will run, and the earlier one it resumes, found before
/// its model is connected.
pub(crate) struct Place {
    data: PathBuf,
    config: Option<PathBuf>,
    /// OpenClank's own directories and files, as [`paths::own`] lists them.
    own: Vec<PathBuf>,
    workspace: Workspace,
    /// The session to resume; `None` for a new one.
    resume: Option<SessionId>,
    /// Whether you trusted the folder just before this start.
    just_trusted: bool,
}

impl Place {
    /// The prompts sent in this place's project folder, for Up and Ctrl+R.
    pub(crate) fn prompts(&self) -> PromptFile {
        PromptFile::new(&self.data, self.workspace.project_root())
    }

    /// What `/config`'s Status tab shows of this place's configuration and
    /// rules; a configuration that cannot be read shows as missing, since
    /// the session's start reports it.
    pub(crate) fn details(&self) -> Vec<String> {
        let rules = RuleFiles::new(&self.workspace, self.config.as_deref(), &self.data);
        let Some(dir) = &self.config else {
            return config::shown::lines(
                Path::new("(no configuration directory)"),
                None,
                &rules,
                None,
            );
        };
        let loaded = config::load(dir, None).ok().flatten();
        let personal = dir.join("AGENTS.md");
        config::shown::lines(
            &dir.join(config::FILE),
            loaded.as_ref(),
            &rules,
            Some(&personal),
        )
    }

    /// Your configuration file, which `/config`'s panel changes; `None`
    /// without a configuration directory.
    pub(crate) fn personal(&self) -> Option<PersonalFile> {
        let data = &self.data;
        self.config
            .as_deref()
            .map(|config| PersonalFile::new(config, data))
    }

    /// The phone remote for a session here, run on `runtime`; `None` without
    /// a configuration directory to keep its settings in.
    pub(crate) fn remote(&self, runtime: tokio::runtime::Handle) -> Option<crate::remote::Runner> {
        let config = self.config.clone()?;
        Some(crate::remote::Runner::new(
            config,
            self.data.clone(),
            keys::os_keychain(),
            runtime,
        ))
    }

    /// The top of the workspace's Git working tree, if it lies in one.
    pub(crate) fn git_root(&self) -> Option<&Path> {
        self.workspace.git_root()
    }

    /// The model the resumed session names last, at its effort, when its
    /// records can be read; opening it says why they cannot.
    fn recorded_model(&self) -> Option<Binding> {
        let id = self.resume?;
        let records = openclank_core::record::read(&self.data.join("sessions"), id).ok()?;
        Conversation::of(&records).ok()?.model
    }
}

/// A session started or resumed.
pub(crate) struct Started {
    pub(crate) session: Session,
    /// The records a resumed session already held, for the interface to
    /// show; empty for a new one.
    pub(crate) history: Vec<Record>,
    /// What the session's first lines say.
    pub(crate) start: openclank_tui::Start,
    /// How auto runs commands as the session starts.
    pub(crate) auto: AutoRuns,
    /// Finds your skills and the project's for the `/` menu.
    pub(crate) menu: SkillMenu,
    /// Finds what Tab completes an `@path` with.
    pub(crate) path_entries: PathEntries,
    /// The project's `AGENTS.md` files the session reads, by their names
    /// from the repository's top.
    pub(crate) project_guidance: Vec<String>,
    /// The workspace's other sessions, for `/resume`.
    pub(crate) others: FolderSessions,
}

/// The runtime a session's engine runs on: one worker thread, with timers
/// and I/O.
pub(crate) fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
}

/// Finds where `opening` runs: the data directory, the workspace at the
/// working directory, and the session to resume, which must be this
/// workspace's.
pub(crate) fn place(opening: Opening) -> Result<Place, LaunchError> {
    let data = paths::data_dir().ok_or(LaunchError::NoDataDir)?;
    let cwd = env::current_dir().map_err(LaunchError::WorkingDir)?;
    crate::filesystem::create_data_directory(&data).map_err(LaunchError::DataDirectory)?;
    let data = std::fs::canonicalize(data).map_err(LaunchError::DataDirectory)?;
    let config = paths::config_dir();
    let own = paths::own(config.as_deref(), &data);
    let workspace = names_as_here(Workspace::open(&cwd, &own).map_err(LaunchError::WorkingDir)?);
    let listed =
        || openclank_core::record::list(&data.join("sessions")).map_err(LaunchError::DataDirectory);
    let root = recorded(&workspace);
    let resume = match opening {
        Opening::New => None,
        Opening::Continue => {
            let listed = listed()?;
            let last = listed
                .iter()
                .filter(|session| {
                    session.workspace == root
                        && session.parent.is_none()
                        && session.first_input.is_some()
                })
                .max_by_key(|session| (session.used, session.id));
            let last =
                last.ok_or_else(|| LaunchError::NoSessionHere(workspace.root().to_owned()))?;
            Some(last.id)
        }
        // A session the list cannot read is opened all the same, which
        // says why it cannot be.
        Opening::Resume(id) => {
            let listed = listed()?;
            let named = listed.iter().find(|session| session.id == id);
            if let Some(parent) = named.and_then(|session| session.parent) {
                return Err(LaunchError::Delegated(parent));
            }
            if let Some(other) = named.filter(|session| session.workspace != root) {
                return Err(LaunchError::OtherWorkspace {
                    id,
                    workspace: other.workspace.clone(),
                });
            }
            Some(id)
        }
    };
    Ok(Place {
        data,
        config,
        own,
        workspace,
        resume,
        just_trusted: false,
    })
}

/// A workspace's sessions other than the one open, read each time `/resume`
/// lists them.
pub(crate) struct FolderSessions {
    sessions: PathBuf,
    workspace: String,
    current: SessionId,
}

impl openclank_tui::Sessions for FolderSessions {
    /// Those you sent something in, without agents' sessions, each with
    /// the last thing you typed: what a goal, a hook or accepting a plan
    /// sends doesn't count.
    fn list(&self) -> io::Result<Vec<Resumable>> {
        let listed = openclank_core::record::list(&self.sessions)?;
        let mut here: Vec<_> = listed
            .into_iter()
            .filter(|session| {
                session.workspace == self.workspace
                    && session.parent.is_none()
                    && session.id != self.current
            })
            .filter_map(|session| {
                Some(Resumable {
                    first: session.first_input?,
                    last: openclank_core::record::last_input(&self.sessions, session.id, |input| {
                        matches!(
                            input.source,
                            InputSource::Tui | InputSource::Stdin | InputSource::ExecArg
                        ) && input.text != openclank_core::session::IMPLEMENT
                    }),
                    id: session.id,
                    used: session.used,
                    fork: session.forked,
                })
            })
            .collect();
        here.sort_by_key(|session| std::cmp::Reverse((session.used, session.id)));
        Ok(here)
    }

    fn held(&self, id: SessionId) -> bool {
        openclank_core::record::held(&self.sessions, id)
    }

    fn claimed(&self) -> bool {
        openclank_core::record::claimed(&self.sessions, self.current)
    }
}

/// The workspace as session headers name it.
fn recorded(workspace: &Workspace) -> String {
    workspace.root().display().to_string()
}

/// The connection to the model `flag` names, or else `OPENCLANK_MODEL`, or
/// else the configuration. The built-in echo needs no configuration; when
/// there is one, its mode still applies.
pub(crate) fn connection(
    flag: Option<&str>,
    redactor: &mut Redactor,
) -> Result<Connection, LaunchError> {
    if let Some(dir) = paths::config_dir() {
        crate::remote::mask_kept_secrets(keys::os_keychain().as_ref(), &dir, redactor);
    }
    let chosen = match flag {
        Some(text) => Some(text.parse().map_err(LaunchError::ModelArg)?),
        None => config::model_variable()?,
    };
    if let Some(model) = chosen.as_ref().filter(|model| connect::is_echo(model)) {
        // The echo needs no configuration, but one there still sets the
        // rest, a resumed echo session's included.
        let echo = connect::echo(model, redactor)?;
        let config = match paths::config_dir() {
            Some(dir) => config::load(&dir, chosen)?,
            None => None,
        };
        return Ok(match config {
            Some(config) => echo.configured(config),
            None => echo,
        });
    }
    let dir = paths::config_dir().ok_or(LaunchError::NoConfigDir)?;
    let file = dir.join(config::FILE);
    let mut config =
        config::load(&dir, chosen)?.ok_or_else(|| LaunchError::NotConfigured(file.clone()))?;
    let model = config.model.take().ok_or(LaunchError::NoModel(file))?;
    if connect::is_echo(&model) {
        return Ok(connect::echo(&model, redactor)?.configured(config));
    }
    let catalog = models::load(
        paths::data_dir().as_deref(),
        std::mem::take(&mut config.models),
    )?;
    let variable = |name: &str| env::var_os(name);
    let keychain = keys::os_keychain();
    let keys = KeyStore::new(keychain.as_ref(), &dir, &variable);
    Ok(connect::connect(&model, config, catalog, &keys, redactor)?)
}

/// The connection for a session at `place`: the model `flag` names, or
/// else the one a resumed session names last, at its effort, while it is
/// still configured, or else the configured one. A recorded model that is
/// configured but cannot be reached, for want of its key say, fails the
/// launch.
pub(crate) fn connection_at(
    place: &Place,
    flag: Option<&str>,
    redactor: &mut Redactor,
) -> Result<Connection, LaunchError> {
    if flag.is_none()
        && let Some(recorded) = place.recorded_model()
    {
        match connection(Some(&recorded.to_string()), redactor) {
            Err(error) if no_longer_configured(&error) => {}
            connected => {
                return connected.map(|mut connection| {
                    connection.binding.effort = recorded.effort;
                    connection
                });
            }
        }
    }
    connection(flag, redactor)
}

/// `workspace` comparing protected names as this platform's file systems
/// do by default.
const fn names_as_here(workspace: Workspace) -> Workspace {
    workspace.with_names(if cfg!(windows) {
        Names::Windows
    } else if cfg!(target_os = "macos") {
        Names::AnyCase
    } else {
        Names::Exact
    })
}

/// Whether `error` says a model is no longer configured: no configuration,
/// or no endpoint for it.
const fn no_longer_configured(error: &LaunchError) -> bool {
    matches!(
        error,
        LaunchError::NotConfigured(_)
            | LaunchError::Config(ConfigError::Invalid {
                problem: config::Problem::ModelEndpoint(_),
                ..
            })
            | LaunchError::Connect(ConnectError::NotConfigured(_))
    )
}

/// Starts the session at `place`: refuses a workspace whose path holds a
/// configured key, which its records could name only redacted, or a rules
/// file that can't be read, and creates the session or resumes it, as
/// `if_held` says when another process holds it. MCP servers still starting
/// stop on `quit`. What is wrong or left out joins `kept`, or goes to
/// standard error when there is none.
pub(crate) fn start(
    place: Place,
    connection: Connection,
    choice: ModeChoice,
    events: EventSink,
    if_held: IfHeld,
    quit: &CancellationToken,
    kept: &mut Option<Vec<String>>,
) -> Result<Started, LaunchError> {
    let Place {
        data,
        config,
        own,
        mut workspace,
        resume,
        just_trusted,
    } = place;
    let root = recorded(&workspace);
    if connection.redactor.finds_key(&root) {
        return Err(LaunchError::KeyInPath);
    }
    let folder = workspace.project_root();
    let rule_files = RuleFiles::new(&workspace, config.as_deref(), &data);
    let rules = rule_files.load();
    if !rules.problems().is_empty() {
        let problems = rules.problems().iter().map(|why| interaction::escaped(why));
        return Err(LaunchError::Rules(problems.collect()));
    }
    let folders = Folders {
        skills: config.as_ref().map(|dir| dir.join("skills")),
        agents: config.as_ref().map(|dir| dir.join("agents")),
        home: env::home_dir(),
        project: folder.to_owned(),
        reserved: &openclank_tui::COMMANDS,
    };
    let (skills, agents, left_out) = folders.find(rules.exclusions(), &connection.redactor);
    interaction::left_out(&left_out, &connection.redactor, kept).map_err(LaunchError::Output)?;
    if let Some(reason) = workspace.unreadable_git() {
        interaction::unreadable_git(reason, &connection.redactor, kept)
            .map_err(LaunchError::Output)?;
    }
    let shell = crate::command::open(
        &mut workspace,
        &connection.excluded_variables,
        connection.network,
        &own,
        &data,
    )
    .map_err(LaunchError::Commands)?;
    let auto = shell.switch(choice).map_err(LaunchError::Auto)?;
    let mcp = mcp_servers(&connection, workspace.root(), quit, kept)?;
    let mcp_found = mcp
        .as_ref()
        .map_or_else(Vec::new, crate::mcp::Servers::found);
    let personal = config.map(|dir| dir.join("AGENTS.md"));
    let files = Arc::new(FileTools::new(
        workspace,
        personal.as_deref(),
        rules.exclusions(),
        Arc::clone(&connection.redactor),
    ));
    let mut start = openclank_tui::Start {
        folder: shown_folder(files.workspace().root()),
        model: connection.binding.clone(),
        model_note: connection.assumed.then(connect::assumed_limits),
        offer_init: just_trusted && resume.is_none() && files.project_guidance().is_empty(),
        mcp: mcp_found,
        sandbox: sandbox_check(choice),
        wide_folder: crate::command::wide_folder(files.workspace().root()),
        copied: None,
    };
    let project_guidance = files.project_guidance().to_vec();
    let sessions = data.join("sessions");
    let redactor = Arc::clone(&connection.redactor);
    let fetcher = openclank_providers::WebFetcher::new(&connection.proxy)?;
    let hooks = hook_runner(&connection, files.workspace().root())?;
    let menu = skill_menu(&folders, &rule_files, &rules, &connection.redactor);
    let path_entries = path_entries(&files, &rule_files, &rules);
    let mut setup = setup(connection, root.clone(), choice.mode(), rules);
    setup.hook_runner = hooks;
    setup.rule_files = Some(rule_files);
    setup.folders = Some(folders);
    setup.left_out = left_out;
    setup.files = Some(files);
    setup.shell = Some(shell);
    setup.fetcher = Some(Arc::new(fetcher));
    setup.mcp = mcp.map(|servers| Arc::new(servers) as Arc<dyn McpServers>);
    setup.skills = skills;
    setup.agents = agents;
    let (session, history, copied) =
        open_session(&sessions, resume, if_held, setup, events, &redactor, kept)?;
    start.copied = copied;
    let others = FolderSessions {
        sessions,
        workspace: root,
        current: session.id(),
    };
    Ok(Started {
        session,
        history,
        start,
        auto,
        menu,
        path_entries,
        project_guidance,
        others,
    })
}

/// The session `resume` names under `sessions`, opened as `if_held` says,
/// with the records it holds and, when it opened as a copy, what the copy
/// says, or a new one under `setup`.
fn open_session(
    sessions: &Path,
    resume: Option<SessionId>,
    if_held: IfHeld,
    setup: Setup,
    events: EventSink,
    redactor: &Arc<Redactor>,
    kept: &mut Option<Vec<String>>,
) -> Result<(Session, Vec<Record>, Option<String>), LaunchError> {
    let Some(id) = resume else {
        let writer = Writer::create(sessions, Arc::clone(redactor))?;
        return Ok((Session::start(writer, setup, events)?, Vec::new(), None));
    };
    let (opened, copied) = open_or_copy(sessions, id, if_held, redactor)?;
    let (history, problems) = with_agents(sessions, &opened.records);
    left_out(&problems, redactor, kept).map_err(LaunchError::Output)?;
    Ok((Session::resume(opened, setup, events)?, history, copied))
}

/// The session `id` under `sessions` opened, taken over as `if_held` says,
/// or, while another process holds it still, a copy of it as `/fork` makes
/// one, with what the copy says of that. The copy only reads the session's
/// file.
fn open_or_copy(
    sessions: &Path,
    id: SessionId,
    if_held: IfHeld,
    redactor: &Arc<Redactor>,
) -> Result<(Opened, Option<String>), LaunchError> {
    let opened = match if_held {
        IfHeld::TakeOver => openclank_core::record::take_over(sessions, id, redactor, LET_GO),
        IfHeld::Copy => openclank_core::record::open(sessions, id, Arc::clone(redactor)),
    };
    match opened {
        Err(OpenError::InUse { pid, .. }) => {
            let records = openclank_core::record::read(sessions, id)?;
            let copy = openclank_core::record::fork(sessions, &records)?;
            let opened = openclank_core::record::open(sessions, copy, Arc::clone(redactor))?;
            let pid = pid.map_or_else(String::new, |pid| format!(" (pid {pid})"));
            let held = match if_held {
                IfHeld::TakeOver => " that didn't let go",
                IfHeld::Copy => "",
            };
            let copied = format!(
                "That session is open in another OpenClank process{pid}{held}, so this is a copy \
                 of it. The original keeps its cost, /undo, agents and background commands; if you \
                 suspended it, `fg` in its terminal brings it back."
            );
            Ok((opened, Some(copied)))
        }
        opened => Ok((opened?, None)),
    }
}

/// The skills in `folders` as the `/` menu lists them when asked, under
/// the rules `rule_files` hold then: each name, and the first line of what
/// it's for. A file that broke since keeps what `rules` read at the start.
fn skill_menu(
    folders: &Folders,
    rule_files: &RuleFiles,
    rules: &Rules,
    redactor: &Arc<Redactor>,
) -> SkillMenu {
    let (folders, redactor) = (folders.clone(), Arc::clone(redactor));
    let (rule_files, rules) = (rule_files.clone(), rules.clone());
    Box::new(move || {
        let (skills, _) =
            Skills::discover(&folders, rule_files.reload(&rules).exclusions(), &redactor);
        let listed = skills.as_slice().iter().map(|skill| {
            let says = skill.description.lines().next().unwrap_or_default();
            (skill.name.clone(), says.trim().to_owned())
        });
        listed.collect()
    })
}

/// What Tab completes an `@path` with in the workspace `files` read, under
/// the exclusions `rule_files` hold then, as a turn reads them again before
/// it attaches a file. A file that broke since keeps what `rules` read at
/// the start.
fn path_entries(files: &Arc<FileTools>, rule_files: &RuleFiles, rules: &Rules) -> PathEntries {
    let (files, rule_files, rules) = (Arc::clone(files), rule_files.clone(), rules.clone());
    Box::new(move |directory, prefix| {
        files
            .workspace()
            .entries(directory, prefix, rule_files.reload(&rules).exclusions())
    })
}

/// What a start in `choice` says of the sandbox: only auto in it probes it,
/// and an auto start that couldn't use it has stopped.
const fn sandbox_check(choice: ModeChoice) -> SandboxCheck {
    match choice {
        ModeChoice::Mode(PermissionMode::Auto) => SandboxCheck::Ready,
        ModeChoice::Mode(PermissionMode::Read | PermissionMode::Ask | PermissionMode::Allow)
        | ModeChoice::AutoWithoutSandbox => SandboxCheck::NotChecked,
    }
}

/// `folder` as you'd type it, under your home as `~`.
fn shown_folder(folder: &Path) -> String {
    let folder = plain(folder);
    let under_home = env::home_dir().and_then(|home| folder.strip_prefix(home).ok());
    match under_home {
        Some(under) if under.as_os_str().is_empty() => "~".to_owned(),
        Some(under) => format!("~{}{}", std::path::MAIN_SEPARATOR, under.display()),
        None => folder.display().to_string(),
    }
}

/// `records`, each `delegated` record followed by the records of the
/// agent's session, so its requests count again, and a sentence for each
/// agent's session that can't be read and is left out.
fn with_agents(sessions: &Path, records: &[Record]) -> (Vec<Record>, Vec<String>) {
    let mut history = Vec::with_capacity(records.len());
    let mut problems = Vec::new();
    // A fork's agents are its own, after its point; the original's stay
    // with it.
    let copied = records.len() - openclank_core::record::since_fork(records).len();
    for (at, record) in records.iter().enumerate() {
        history.push(record.clone());
        if let RecordBody::Delegated(delegated) = &record.body
            && at >= copied
        {
            match openclank_core::record::read(sessions, delegated.child) {
                Ok(agent) => history.extend(agent),
                Err(error) => problems.push(format!(
                    "the agent {}'s session is left out, so what it spent isn't counted: {error}",
                    delegated.agent
                )),
            }
        }
    }
    (history, problems)
}

/// Asks at the terminal whether you trust `place`'s project folder unless
/// it is listed already, with what the sandbox's check found when it isn't
/// usable, and lists it on a yes; `quit` cancelled answers no. A folder
/// whose path holds a key the connection's redactor knows is refused first,
/// so the question never shows it, and so is a start in sandboxed auto in
/// your home folder or at a root, which no answer would let start. A headless
/// start doesn't ask. Returns the fullscreen view for the session:
/// `screen`, which the one before left up, or the question's, unless the
/// session draws in the scrollback.
pub(crate) fn trust_folder(
    place: &mut Place,
    connection: &Connection,
    choice: ModeChoice,
    screen: Option<Restore>,
    quit: &CancellationToken,
) -> Result<Option<Restore>, LaunchError> {
    if connection.redactor.finds_key(&recorded(&place.workspace)) {
        return Err(LaunchError::KeyInPath);
    }
    let folder = place.workspace.project_root();
    if trust::trusted(&place.data, folder).map_err(LaunchError::Trust)? {
        return Ok(screen);
    }
    if choice == ModeChoice::Mode(PermissionMode::Auto) {
        crate::command::in_a_project(place.workspace.root()).map_err(LaunchError::Auto)?;
    }
    let sandbox = match choice {
        ModeChoice::AutoWithoutSandbox => {
            let asked = if connection.mode == Some(choice) {
                "Sandbox off, as mode in config.toml asks"
            } else {
                "Sandbox off, as --no-sandbox asked"
            };
            Some(match crate::command::wide_folder(place.workspace.root()) {
                Some(wide) => format!("{asked}. {}", wide.named()),
                None => asked.to_owned(),
            })
        }
        ModeChoice::Mode(_) => crate::command::sandbox::status_outside(connection.network, folder)
            .err()
            .map(|unavailable| format!("Sandbox {unavailable}")),
    };
    let screen = interaction::trust(folder, sandbox.as_deref(), screen, quit)
        .map_err(LaunchError::Output)?
        .ok_or_else(|| LaunchError::Untrusted(folder.to_owned()))?;
    trust::trust(&place.data, folder).map_err(LaunchError::Trust)?;
    place.just_trusted = true;
    Ok((connection.tui == Screen::Fullscreen).then_some(screen))
}

/// What runs your hooks, in the shell commands in `workspace` use, when
/// you have any.
fn hook_runner(
    connection: &Connection,
    workspace: &Path,
) -> Result<Option<Arc<dyn HookRunner>>, LaunchError> {
    if connection.hooks.is_empty() {
        return Ok(None);
    }
    let runner = crate::command::Hooks::open(workspace, &connection.excluded_variables)
        .map_err(LaunchError::Commands)?;
    Ok(Some(Arc::new(runner)))
}

fn setup(connection: Connection, workspace: String, mode: PermissionMode, rules: Rules) -> Setup {
    Setup {
        workspace,
        mode,
        rules,
        rule_files: None,
        model: connection.binding,
        provider: connection.provider,
        prices: connection.prices,
        models: Arc::new(connection.models),
        system: openclank_core::behavior::implementer_prefix(),
        limits: Limits {
            max_output_tokens: MAX_OUTPUT_TOKENS,
            idle_timeout: IDLE_TIMEOUT,
        },
        files: None,
        shell: None,
        fetcher: None,
        mcp: None,
        skills: Skills::default(),
        agents: Agents::default(),
        folders: None,
        left_out: Vec::new(),
        max_agents: connection.max_agents,
        roles: connection.roles,
        hooks: Arc::new(connection.hooks),
        hook_runner: None,
        pause: Arc::new(Clock),
    }
}

/// The MCP servers the configuration starts in `workspace`, with a line
/// said for each name whose tools are left out; none without a configured
/// server.
fn mcp_servers(
    connection: &Connection,
    workspace: &Path,
    quit: &CancellationToken,
    kept: &mut Option<Vec<String>>,
) -> Result<Option<crate::mcp::Servers>, LaunchError> {
    if connection.mcp_servers.is_empty() {
        return Ok(None);
    }
    let (servers, problems) = crate::mcp::start(
        &connection.mcp_servers,
        workspace,
        &connection.excluded_variables,
        &connection.proxy,
        &connection.redactor,
        quit,
    );
    left_out(&problems, &connection.redactor, kept).map_err(LaunchError::Output)?;
    Ok(Some(servers))
}

/// Waits on the runtime's clock.
struct Clock;

impl Pause for Clock {
    fn sleep(&self, duration: Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(tokio::time::sleep(duration))
    }

    /// From the clock's nanoseconds: spreading retries needs no stronger
    /// randomness.
    fn jitter(&self) -> f64 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.subsec_nanos());
        f64::from(nanos % 2001) / 1000.0 - 1.0
    }
}

#[cfg(test)]
mod tests {
    use openclank_core::record::{Binding, Header, InputState, SCHEMA, UserInput};
    use openclank_tui::Sessions;

    use super::*;

    #[test]
    fn a_folder_a_start_is_refused_in_is_named_without_its_resolved_prefix() {
        let folder = || PathBuf::from(r"\\?\C:\repo");
        let id = SessionId::generate();
        let other = LaunchError::OtherWorkspace {
            id,
            workspace: folder().display().to_string(),
        };
        assert_eq!(
            [
                LaunchError::Untrusted(folder()),
                LaunchError::NoSessionHere(folder()),
                other
            ]
            .map(|e| e.to_string()),
            [
                r"C:\repo is not trusted; nothing was started".to_owned(),
                r"no earlier session in C:\repo".to_owned(),
                format!(r"session {id} belongs to C:\repo; run openclank from there to resume it"),
            ]
        );
    }

    #[test]
    fn tab_and_the_menu_leave_out_what_a_since_broken_file_excludes() {
        let scratch = crate::fixture::Scratch::created("offered");
        let project = std::fs::canonicalize(&*scratch).unwrap();
        for dir in [".git", "secrets", "src", ".openclank/skills/notes"] {
            std::fs::create_dir_all(project.join(dir)).unwrap();
        }
        let skill = "---\nname: notes\ndescription: Takes notes.\n---\nNote.\n";
        std::fs::write(project.join(".openclank/skills/notes/SKILL.md"), skill).unwrap();
        let config = project.join(".openclank/config.toml");
        std::fs::write(&config, "exclude = [\"secrets/\", \"notes/\"]\n").unwrap();
        let workspace = Workspace::open(&project, &[]).unwrap();
        let rule_files = RuleFiles::new(&workspace, None, &project.join("data"));
        let rules = rule_files.load();
        let files = FileTools::new(workspace, None, rules.exclusions(), Arc::default());
        let folders = Folders {
            skills: None,
            agents: None,
            home: None,
            project,
            reserved: &[],
        };
        let entries = path_entries(&Arc::new(files), &rule_files, &rules);
        let menu = skill_menu(&folders, &rule_files, &rules, &Arc::default());
        std::fs::write(&config, "exclude = [\n").unwrap();
        assert_eq!(entries("", "s"), ["src/"]);
        assert!(menu().iter().all(|(name, _)| name != "notes"));
        std::fs::write(&config, "").unwrap();
        assert_eq!(entries("", "s"), ["secrets/", "src/"]);
        assert!(menu().iter().any(|(name, _)| name == "notes"));
    }

    #[test]
    fn resume_lists_this_folders_sessions_you_typed_in_by_last_use_with_your_last_message() {
        let sessions = crate::fixture::Scratch::created("sessions");
        let session = |workspace: &str, inputs: &[(&str, InputSource)]| {
            let mut writer = Writer::create(&sessions, Arc::default()).unwrap();
            writer
                .append(RecordBody::Header(Header {
                    schema: SCHEMA,
                    workspace: workspace.to_owned(),
                    model: Binding {
                        endpoint: "local".to_owned(),
                        model: "qwen".to_owned(),
                        effort: None,
                    },
                    openclank: "0.0.0".to_owned(),
                    forked: None,
                }))
                .unwrap();
            for &(text, source) in inputs {
                let input = UserInput {
                    text: text.to_owned(),
                    source,
                    state: InputState::Immediate,
                };
                writer.append(RecordBody::UserInput(input)).unwrap();
            }
            writer.session()
        };
        let older = session(
            "/work",
            &[
                ("plan the cache", InputSource::Tui),
                ("make it smaller", InputSource::Tui),
                (openclank_core::session::IMPLEMENT, InputSource::Tui),
                ("keep going", InputSource::Goal),
            ],
        );
        session("/work", &[]);
        session("/elsewhere", &[("not here", InputSource::Tui)]);
        let newer = session("/work", &[("fix the parser", InputSource::Tui)]);
        let current = session("/work", &[("this one", InputSource::Tui)]);
        // Used after the newer one was made.
        std::fs::File::options()
            .write(true)
            .open(sessions.join(older.to_string()).join("session.jsonl"))
            .unwrap()
            .set_modified(SystemTime::now() + Duration::from_hours(1))
            .unwrap();
        let listed = FolderSessions {
            sessions: sessions.to_path_buf(),
            workspace: "/work".to_owned(),
            current,
        }
        .list()
        .unwrap();
        let shown: Vec<_> = listed
            .iter()
            .map(|session| (session.id, session.first.as_str(), session.last.as_deref()))
            .collect();
        assert_eq!(
            shown,
            [
                (older, "plan the cache", Some("make it smaller")),
                (newer, "fix the parser", Some("fix the parser")),
            ]
        );
    }

    /// A session under `sessions` with one message in it, held by the
    /// writer returned.
    fn held_session(sessions: &Path) -> Writer {
        let mut writer = Writer::create(sessions, Arc::default()).unwrap();
        writer
            .append(RecordBody::Header(Header {
                schema: SCHEMA,
                workspace: "/work".to_owned(),
                model: Binding {
                    endpoint: "local".to_owned(),
                    model: "qwen".to_owned(),
                    effort: None,
                },
                openclank: "0.0.0".to_owned(),
                forked: None,
            }))
            .unwrap();
        let input = UserInput {
            text: "fix the parser".to_owned(),
            source: InputSource::Tui,
            state: InputState::Immediate,
        };
        writer.append(RecordBody::UserInput(input)).unwrap();
        writer
    }

    #[test]
    fn a_session_another_process_holds_opens_as_a_copy_that_names_the_process() {
        let sessions = crate::fixture::Scratch::created("sessions");
        let writer = held_session(&sessions);
        let id = writer.session();
        let file = sessions.join(id.to_string()).join("session.jsonl");
        let written = std::fs::read(&file).unwrap();
        let (copy, copied) = open_or_copy(&sessions, id, IfHeld::Copy, &Arc::default()).unwrap();
        let copied = copied.unwrap();
        assert!(copied.starts_with("That session is open in another OpenClank process"));
        // Windows keeps a held lock from being read.
        let pid = format!("process (pid {}), so this is a copy", std::process::id());
        assert_eq!(copied.contains(&pid), cfg!(unix), "{copied}");
        assert_ne!(copy.writer.session(), id);
        assert!(copy.records.iter().any(|record| matches!(
            &record.body,
            RecordBody::UserInput(input) if input.text == "fix the parser"
        )));
        assert_eq!(std::fs::read(&file).unwrap(), written);
        drop(writer);
        let (opened, copied) = open_or_copy(&sessions, id, IfHeld::Copy, &Arc::default()).unwrap();
        assert_eq!((opened.writer.session(), copied), (id, None));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_at_the_claims_name_is_never_followed() {
        use std::os::unix::fs::symlink;
        let sessions = crate::fixture::Scratch::created("sessions");
        let outside = crate::fixture::Scratch::created("outside");
        let writer = held_session(&sessions);
        let id = writer.session();
        let claim = sessions.join(id.to_string()).join("claim");
        symlink(outside.join("made"), &claim).unwrap();
        let refused = openclank_core::record::take_over(
            &sessions,
            id,
            &Arc::default(),
            Duration::from_millis(200),
        );
        assert!(matches!(refused, Err(OpenError::InUse { .. })));
        assert!(!outside.join("made").exists(), "nothing made through it");
        assert!(std::fs::symlink_metadata(&claim).is_err(), "withdrawn");
        std::fs::write(outside.join("kept"), "kept").unwrap();
        symlink(outside.join("kept"), &claim).unwrap();
        drop(writer);
        openclank_core::record::open(&sessions, id, Arc::default()).unwrap();
        assert!(std::fs::symlink_metadata(&claim).is_err(), "the link went");
        assert_eq!(
            std::fs::read_to_string(outside.join("kept")).unwrap(),
            "kept"
        );
    }

    #[test]
    fn protected_names_are_compared_in_any_case_where_the_file_system_does() {
        let dir = crate::fixture::Scratch::created("names");
        let workspace = names_as_here(Workspace::open(&dir, &[]).unwrap());
        let location = workspace.locate(".openclank/CONFIG.TOML").unwrap();
        assert_eq!(
            workspace.is_protected(&location),
            cfg!(any(windows, target_os = "macos"))
        );
        let exact = workspace.locate(".openclank/config.toml").unwrap();
        assert!(workspace.is_protected(&exact));
        // Distinct files but on Windows, which reads them as `config.toml`.
        for other in [".openclank/config.toml.", ".openclank/config.toml:backup"] {
            let location = workspace.locate(other).unwrap();
            assert_eq!(workspace.is_protected(&location), cfg!(windows), "{other}");
        }
    }

    #[test]
    fn only_an_auto_start_says_whether_the_sandbox_is_ready() {
        for unchecked in [
            PermissionMode::Read.into(),
            PermissionMode::Ask.into(),
            PermissionMode::Allow.into(),
            ModeChoice::AutoWithoutSandbox,
        ] {
            assert_eq!(sandbox_check(unchecked), SandboxCheck::NotChecked);
        }
        assert_eq!(
            sandbox_check(PermissionMode::Auto.into()),
            SandboxCheck::Ready
        );
    }

    #[test]
    fn only_a_model_no_longer_configured_gives_way_to_the_configured_one() {
        let removed = [
            LaunchError::NotConfigured(PathBuf::from("config.toml")),
            LaunchError::Config(ConfigError::Invalid {
                path: PathBuf::from("config.toml"),
                problem: config::Problem::ModelEndpoint("gone".to_owned()),
            }),
            LaunchError::Connect(ConnectError::NotConfigured("gone".to_owned())),
        ];
        assert!(removed.iter().all(no_longer_configured));
        let unreachable = [
            LaunchError::Connect(ConnectError::Echo),
            LaunchError::Connect(ConnectError::KeyAtStart("there".to_owned())),
            LaunchError::NoConfigDir,
        ];
        assert!(!unreachable.iter().any(no_longer_configured));
    }

    #[test]
    fn the_flag_wins_over_the_configured_mode() {
        let starts = |flag, configured| mode(flag, configured, false);
        assert_eq!(starts(None, None), PermissionMode::Ask.into());
        let allow = Some(Mode::Allow);
        for configured in [PermissionMode::Read.into(), ModeChoice::AutoWithoutSandbox] {
            assert_eq!(starts(None, Some(configured)), configured);
            assert_eq!(
                starts(allow, Some(configured)),
                PermissionMode::Allow.into()
            );
            // `auto` on the command line is auto in the sandbox.
            let auto = starts(Some(Mode::Auto), Some(configured));
            assert_eq!(auto, PermissionMode::Auto.into());
        }
    }

    #[test]
    fn no_sandbox_means_auto_without_it_and_nothing_in_another_mode() {
        for auto in [
            mode(Some(Mode::Auto), None, true),
            mode(None, Some(PermissionMode::Auto.into()), true),
        ] {
            assert_eq!(auto, ModeChoice::AutoWithoutSandbox);
        }
        for flag in [None, Some(Mode::Read), Some(Mode::Ask), Some(Mode::Allow)] {
            let configured = flag.map(|_| PermissionMode::Auto.into());
            assert_eq!(mode(flag, configured, true), mode(flag, configured, false));
        }
    }

    #[test]
    fn shared_startup_supplies_the_literal_behavior_and_the_chosen_mode() {
        let connection = connect::echo(&"echo/echo".parse().unwrap(), &Redactor::new()).unwrap();
        let setup = setup(
            connection,
            "/work".to_owned(),
            PermissionMode::Allow,
            Rules::default(),
        );
        assert_eq!(setup.system, openclank_core::behavior::implementer_prefix());
        assert_eq!(setup.mode, PermissionMode::Allow);
        assert_eq!(setup.workspace, "/work");
    }
}
