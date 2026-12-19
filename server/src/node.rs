//! Execution nodes: where a turn runs. The service speaks to one `Node` whatever it is: this
//! process (personal edition), the team server's own sandboxes, or an admin's desktop (work
//! computers). Each is started, stopped and taken back after a restart the same way, and every
//! run that outlives the service has a row in `runs` naming its node.
use crate::{hooks, runner, tool_proxy::Executor, App};
use serde_json::Value;
use tokio::sync::{mpsc, watch};

/// The team server itself, in `runs.node` and the entry's `nodes`; a desktop is its device id.
pub const SERVER: &str = "server";

pub enum Node {
    /// A child process of this service, as the personal edition runs: not taken back.
    Here,
    /// A sandbox of its own on the team server, by its run id and optional turn author.
    Sandbox(String, Option<String>),
    Desktop(String, Option<String>, Option<String>),
}

/// Runs still going on a node: taken back when the service starts again. A desktop's `run` is
/// its job id; `batch` is the last of its output batches saved, `kept_*` the sandbox's lines.
pub fn init(c: &rusqlite::Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS runs(task_id TEXT PRIMARY KEY,run TEXT NOT NULL UNIQUE,
         node TEXT NOT NULL,kept_out INTEGER NOT NULL DEFAULT 0,kept_err INTEGER NOT NULL DEFAULT 0,
         batch INTEGER NOT NULL DEFAULT 0,caps TEXT);
         CREATE INDEX IF NOT EXISTS idx_runs_node ON runs(node);
         CREATE TABLE IF NOT EXISTS run_calls(run TEXT NOT NULL,call TEXT NOT NULL,result TEXT,
         PRIMARY KEY(run,call))",
    )
}

impl Node {
    /// Where a turn of this Bot's runs: the desktop it was moved to, else the team's sandbox.
    pub fn of(
        a: &App,
        computer: Option<&str>,
        owner: Option<String>,
        team_author: Option<String>,
    ) -> Self {
        match computer {
            Some(computer) => Self::Desktop(computer.to_owned(), owner, team_author),
            None if a.hooks.policy().in_team(a) && cfg!(unix) => {
                Self::Sandbox(uuid::Uuid::new_v4().to_string(), team_author)
            }
            None => Self::Here,
        }
    }

    /// The sandbox's run id.
    pub fn sandbox(&self) -> Option<&str> {
        match self {
            Self::Sandbox(run, _) => Some(run),
            _ => None,
        }
    }

    /// The node's own count of turns, when a team counts them: waits for one unless stopped
    /// first (`None`), saying `queued` while it waits. Accounts against `author` (or the node's
    /// own `team_author`) instead of `member.user()` so one member's parallel tabs on a Team Bot
    /// cannot starve the company's server slots.
    pub async fn slot_for(
        &self,
        a: &App,
        said: mpsc::Sender<(String, Value)>,
        mut stop: watch::Receiver<bool>,
        author: Option<&str>,
    ) -> Option<Option<hooks::Slot>> {
        let (node, node_author) = match self {
            Self::Here => return Some(None),
            Self::Sandbox(_, node_author) => (SERVER, node_author.as_deref()),
            Self::Desktop(computer, _, node_author) => (computer.as_str(), node_author.as_deref()),
        };
        if !a.hooks.policy().in_team(a) {
            return Some(None);
        }
        tokio::select! {
            slot = a.hooks.execution().take_turn_slot(a, node, author.or(node_author), said) => Some(slot),
            _ = stop.changed() => None,
        }
    }

    /// Only the machine that owns the CLI and API settings can choose a local transport.
    pub(crate) fn dispatch(&self, launch: &runner::Launch<'_>) -> Result<Dispatch<'_>, String> {
        match self {
            Self::Desktop(computer, owner, author) => Ok(Dispatch::Desktop(
                computer,
                owner.as_deref(),
                author.as_deref(),
            )),
            _ => launch.route().map(Dispatch::Local),
        }
    }
}

pub(crate) enum Dispatch<'a> {
    Local(runner::Route),
    Desktop(&'a str, Option<&'a str>, Option<&'a str>),
}

impl Dispatch<'_> {
    pub(crate) fn can_resume(&self, launch: &runner::Launch<'_>, api_session: bool) -> bool {
        match self {
            Self::Local(route) => route.can_resume(launch, api_session),
            Self::Desktop(..) => true,
        }
    }

    /// Starts the turn there and follows it to its end; its output goes to `sink`. A `fork` of
    /// the session it resumes runs only on this computer's CLI.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run(
        self,
        task: &str,
        bot: &str,
        launch: runner::Launch<'_>,
        tools: Option<&Value>,
        api_session: bool,
        fork: Option<(&str, &str)>,
        language: &str,
        execute: &Executor,
        stop: watch::Receiver<bool>,
        sink: mpsc::Sender<(String, Value)>,
    ) -> Result<(), String> {
        let a = launch.app;
        // The same command proxy policy goes with a shared Bot to its execution node.
        #[cfg(unix)]
        let blocked_origins = (a.hooks.policy().capped(a, launch.access)
            == runner::Access::Workspace)
            .then(|| a.hooks.vault().deployment_origins(a, bot))
            .flatten()
            .map(|origins| {
                let mut blocked = origins?;
                blocked.extend_from_slice(launch.origins);
                Ok::<_, String>(blocked)
            })
            .transpose()?;
        #[cfg(unix)]
        let launch = runner::Launch {
            origins: blocked_origins.as_deref().unwrap_or(launch.origins),
            ..launch
        };
        let (computer, owner, team_author) = match self {
            Self::Desktop(computer, owner, team_author) => (computer, owner, team_author),
            Self::Local(route) => {
                let warm = tools.map(|tools| runner::WarmTurn {
                    task,
                    bot_id: bot,
                    tools,
                    execute,
                });
                return runner::run_local(launch, route, warm, fork, stop, sink).await;
            }
        };
        if fork.is_some() {
            return Err(runner::FORK_REFUSED.into());
        }
        let folder = launch
            .managed_project
            .ok_or("这个 Bot 用的是主服务器上已有的文件夹，只能在主服务器上运行。")?;
        a.hooks
            .execution()
            .run_remote_turn(
                a,
                crate::hooks::RemoteTurn {
                    task,
                    bot,
                    computer,
                    owner,
                    team_author,
                    api_session,
                    launch,
                    folder,
                    tools: tools.cloned().unwrap_or_default(),
                    language,
                    execute: execute.clone(),
                    stop,
                    sink,
                },
            )
            .await
    }
}

/// The turns still going on any node when this workbench was loaded, each taken back.
pub fn take_back(a: &App) {
    #[cfg(unix)]
    crate::resume_runs(a);
    a.hooks.execution().resume(a);
}
