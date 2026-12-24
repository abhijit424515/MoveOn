mod hook;
mod launchd;
mod plan;
mod runner;
mod server;
mod store;
mod track;
mod util;

use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;
use store::{Session, Snapshot, Store, TaskUpdate};

#[derive(Parser)]
#[command(
    name = "moveon",
    version,
    about = "Track what every Claude Code session is for, its phases, and its long-running work (http://127.0.0.1:7777)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args, Clone, Default)]
pub struct SessionOpts {
    #[arg(
        long,
        env = "MOVEON_SESSION",
        help = "Session id (default: $CLAUDE_CODE_SESSION_ID, else \"terminal\")"
    )]
    pub session: Option<String>,
    #[arg(
        long,
        help = "Name shown on the session's block (overwrites the current name)"
    )]
    pub session_name: Option<String>,
}

#[derive(Args)]
pub struct SetArgs {
    #[arg(help = "Task key, unique within the session (e.g. dl-model, pr-1234)")]
    key: String,
    #[arg(long)]
    title: Option<String>,
    #[arg(long, help = "Percent complete, 0-100")]
    pct: Option<f64>,
    #[arg(long, value_parser = util::parse_size, help = "Amount done; accepts sizes like 300M, 16.8G, 1.5GiB")]
    current: Option<f64>,
    #[arg(long, value_parser = util::parse_size, help = "Total amount; accepts sizes like 300M, 16.8G, 1.5GiB")]
    total: Option<f64>,
    #[arg(long, help = "Unit for current/total, e.g. bytes, pages, files")]
    unit: Option<String>,
    #[arg(long, help = "Current state, ideally one of --states")]
    state: Option<String>,
    #[arg(
        long,
        help = "Every state in order, comma-separated: \"open,checks,approved,merged\""
    )]
    states: Option<String>,
    #[arg(long, help = "One-line detail shown under the task")]
    note: Option<String>,
    #[arg(
        long,
        help = "Process doing the work; the board shows \"process gone\" if it dies"
    )]
    pid: Option<i64>,
    #[arg(long, value_parser = util::parse_duration, help = "Mark stale after this long without updates: 90, 90s, 10m, 2h, 1d (default 15m)")]
    stale_after: Option<f64>,
    #[command(flatten)]
    session: SessionOpts,
}

#[derive(Args)]
pub struct FinishArgs {
    key: String,
    #[arg(long, help = "One-line result")]
    note: Option<String>,
    #[command(flatten)]
    session: SessionOpts,
}

#[derive(Args)]
pub struct RunArgs {
    pub key: String,
    #[arg(long, help = "Title (default: the command line)")]
    pub title: Option<String>,
    #[arg(long, value_parser = util::parse_duration, help = "Mark stale after this long without new output (default 15m)")]
    pub stale_after: Option<f64>,
    #[command(flatten)]
    pub session: SessionOpts,
    #[arg(
        required = true,
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "CMD",
        help = "Command to run, after --"
    )]
    pub cmd: Vec<String>,
}

#[derive(Args)]
pub struct WatchArgs {
    pub key: String,
    #[arg(long, help = "File whose size is the progress")]
    pub file: Option<String>,
    #[arg(long, value_parser = util::parse_size, help = "Expected final size, e.g. 16.8G")]
    pub total: Option<f64>,
    #[arg(long, help = "Unit (default: bytes with --file)")]
    pub unit: Option<String>,
    #[arg(long, help = "Process doing the work; the watch ends when it exits")]
    pub pid: Option<i64>,
    #[arg(long)]
    pub title: Option<String>,
    #[arg(long)]
    pub note: Option<String>,
    #[arg(long, default_value_t = 2.0, help = "Seconds between checks")]
    pub interval: f64,
    #[arg(long, value_parser = util::parse_duration, default_value = "10m", help = "Without --pid, fail when the file stops growing for this long")]
    pub idle_timeout: f64,
    #[command(flatten)]
    pub session: SessionOpts,
}

#[derive(Args)]
pub struct PollArgs {
    pub key: String,
    #[arg(
        long,
        help = "Shell command run every --interval; its last stdout line is a bare percent or a JSON object with any of pct, current, total, unit, state, states, note, title, waiting (true while blocked on someone), and status (done, failed, cancelled) to finish"
    )]
    pub probe: String,
    #[arg(long)]
    pub title: Option<String>,
    #[arg(long, value_parser = util::parse_duration, default_value = "15s", help = "Time between probes: 15, 15s, 2m")]
    pub interval: f64,
    #[arg(long, help = "Finish when this process exits, after one last probe")]
    pub pid: Option<i64>,
    #[arg(
        long,
        default_value_t = 5,
        help = "Fail the task after this many probe failures in a row"
    )]
    pub max_errors: u32,
    #[arg(
        long,
        help = "Keep polling in the background after this command returns"
    )]
    pub detach: bool,
    #[arg(
        long,
        help = "Exit with code 3 and a STUCK line once pct, current, total and state stay unchanged for this many probes in a row, handing tracking to a detached poller; a probe reporting \"waiting\": true resets the count"
    )]
    pub stuck_after: Option<u32>,
    #[command(flatten)]
    pub session: SessionOpts,
}

#[derive(Args)]
pub struct RmArgs {
    #[arg(help = "Task key to remove")]
    key: Option<String>,
    #[arg(long, help = "Remove this session's finished tasks")]
    finished: bool,
    #[arg(
        long,
        requires = "finished",
        help = "With --finished, remove finished tasks of every session in this account"
    )]
    all_sessions: bool,
    #[arg(long, help = "Remove this session's block and all its tasks")]
    session_all: bool,
    #[command(flatten)]
    session: SessionOpts,
}

#[derive(Args)]
pub struct NameArgs {
    name: String,
    #[arg(long, env = "MOVEON_SESSION")]
    session: Option<String>,
}

#[derive(Args)]
pub struct PlanArgs {
    #[arg(long, value_parser = plan::parse_kind, help = "fix, review, task, idea or ask (ask needs no phases)")]
    kind: String,
    #[arg(
        long,
        help = "Repository or product the work belongs to, e.g. backend-connectors"
    )]
    project: Option<String>,
    #[arg(
        long = "ref",
        help = "Ticket or pull request, e.g. NEX-23042 or backend-connectors#3081"
    )]
    reference: Option<String>,
    #[arg(long, value_parser = plan::parse_goal, help = "What this session achieves, at most 40 characters")]
    goal: String,
    #[arg(long, help = "Observable condition that closes the session")]
    done_when: Option<String>,
    #[arg(long, env = "MOVEON_SESSION")]
    session: Option<String>,
}

#[derive(Args)]
pub struct WaitArgs {
    #[arg(help = "What the session is waiting for, e.g. \"review of #3081\"")]
    on: String,
    #[arg(long, env = "MOVEON_SESSION")]
    session: Option<String>,
}

#[derive(Args)]
pub struct LsArgs {
    #[arg(
        long,
        help = "List every session of this Claude account, not just this one"
    )]
    all: bool,
    #[arg(long, help = "Print the board state as JSON")]
    json: bool,
    #[arg(long, env = "MOVEON_SESSION")]
    session: Option<String>,
}

#[derive(Args)]
pub struct ServeArgs {
    #[arg(long, default_value = "127.0.0.1")]
    host: String,
    #[arg(long, env = "MOVEON_PORT", default_value_t = 7777)]
    port: u16,
}

#[derive(Args)]
pub struct InstallArgs {
    #[arg(
        long,
        help = "Also write the skill into this skills folder, for agents without the plugin"
    )]
    skills_dir: Option<PathBuf>,
    #[arg(long, help = "Only write the skill, not the launchd agent")]
    skill_only: bool,
}

#[derive(Subcommand)]
enum Cmd {
    #[command(about = "Create or update a task")]
    Set(SetArgs),
    #[command(about = "Mark a task done")]
    Done(FinishArgs),
    #[command(about = "Mark a task failed")]
    Fail(FinishArgs),
    #[command(about = "Mark a task cancelled")]
    Cancel(FinishArgs),
    #[command(
        about = "Run a command as a task: live output tail, NN% progress, done/failed from its exit code"
    )]
    Run(RunArgs),
    #[command(about = "Track a growing file and/or a process until it finishes")]
    Watch(WatchArgs),
    #[command(
        about = "Keep a task up to date on its own by running a probe command on an interval until it reports done"
    )]
    Poll(PollArgs),
    #[command(about = "Remove a task, finished tasks, or this session's block")]
    Rm(RmArgs),
    #[command(about = "Name this session's block on the board")]
    Name(NameArgs),
    #[command(about = "Say what this session is for and when it is finished")]
    Plan(PlanArgs),
    #[command(about = "Say that only an outside event is left, until the next prompt")]
    Wait(WaitArgs),
    #[command(about = "Handle a Claude Code hook event from stdin", hide = true)]
    Hook,
    #[command(about = "List tasks")]
    Ls(LsArgs),
    #[command(about = "Run the board server")]
    Serve(ServeArgs),
    #[command(about = "Open this Claude account's board in the browser")]
    Open,
    #[command(about = "Install the launchd agent")]
    Install(InstallArgs),
    #[command(about = "Remove the launchd agent")]
    Uninstall,
}

pub const DEFAULT_PROFILE: &str = "work";

fn session_id(given: Option<&str>) -> String {
    given
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
        .or_else(|| util::env_nonempty("CLAUDE_CODE_SESSION_ID"))
        .unwrap_or_else(|| "terminal".into())
}

fn profile() -> String {
    if let Some(p) = util::env_nonempty("MOVEON_PROFILE") {
        return p;
    }
    if let Some(dir) = util::env_nonempty("CLAUDE_CONFIG_DIR")
        .as_deref()
        .and_then(util::basename)
    {
        let name = dir.strip_prefix(".claude-").unwrap_or(&dir);
        let name = name.strip_prefix('.').unwrap_or(name);
        if !name.is_empty() && name != "claude" {
            return name.to_string();
        }
    }
    DEFAULT_PROFILE.into()
}

fn session(id: Option<&str>, name: Option<String>) -> Session {
    let id = session_id(id);
    let cwd = std::env::current_dir()
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let fallback_name = util::env_nonempty("MOVEON_SESSION_NAME")
        .or_else(|| cwd.as_deref().and_then(util::basename))
        .unwrap_or_else(|| id.clone());
    Session {
        id,
        name: name.filter(|n| !n.trim().is_empty()),
        fallback_name,
        cwd,
        profile: profile(),
    }
}

impl SessionOpts {
    fn resolve(&self) -> Session {
        session(self.session.as_deref(), self.session_name.clone())
    }
}

fn amount(v: f64, unit: Option<&str>) -> String {
    if util::is_bytes_unit(unit) {
        util::human_bytes(v)
    } else {
        let n = (v * 100.0).round() / 100.0;
        match unit {
            Some(u) => format!("{n} {u}"),
            None => format!("{n}"),
        }
    }
}

fn print_listing(snap: &Snapshot) {
    if snap.sessions.is_empty() {
        println!("no tasks");
        return;
    }
    for s in &snap.sessions {
        println!(
            "{}  [{}]  {}  {}",
            s.name,
            s.profile.as_deref().unwrap_or("-"),
            s.id,
            s.cwd.as_deref().unwrap_or("")
        );
        if let Some(state) = &s.track.state {
            let on = s.track.waiting_on.as_deref().unwrap_or("");
            let open = if s.open { "open" } else { "closed" };
            println!("  {state} {on} ({open})");
        }
        if let Some(d) = &s.track.done_when {
            println!("  done when: {d}");
        }
        for p in &s.phases {
            println!("  {}. {}  {}", p.id, p.subject, p.status);
        }
        for t in &s.tasks {
            let mut parts = vec![t.key.clone(), t.shown_status.clone()];
            if let Some(title) = &t.title {
                parts.push(format!("\"{title}\""));
            }
            if let Some(p) = t.pct {
                parts.push(format!("{p:.1}%"));
            }
            match (t.current, t.total) {
                (Some(c), Some(total)) => parts.push(format!(
                    "{} / {}",
                    amount(c, t.unit.as_deref()),
                    amount(total, t.unit.as_deref())
                )),
                (Some(c), None) => parts.push(amount(c, t.unit.as_deref())),
                _ => {}
            }
            if let Some(eta) = t.eta_s {
                parts.push(format!("ETA {}", util::human_duration(eta)));
            }
            if let Some(state) = &t.state {
                parts.push(format!("[{state}]"));
            }
            if let Some(note) = &t.note {
                parts.push(format!("- {note}"));
            }
            parts.push(format!(
                "({} ago)",
                util::human_duration(snap.now - t.updated_at)
            ));
            println!("  {}", parts.join("  "));
        }
    }
}

type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn ls(args: LsArgs) -> Res<()> {
    let mut store = Store::open()?;
    let snap = if args.all {
        store.snapshot(Some(&profile()))?
    } else {
        let id = session_id(args.session.as_deref());
        let mut snap = store.snapshot(None)?;
        snap.sessions.retain(|s| s.id == id);
        snap
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&snap)?);
    } else {
        print_listing(&snap);
    }
    Ok(())
}

fn rm(args: RmArgs) -> Res<()> {
    let mut store = Store::open()?;
    let id = session_id(args.session.session.as_deref());
    let removed = if args.session_all {
        store.delete_session(&id)?
    } else if args.finished {
        if args.all_sessions {
            store.delete_finished_in_profile(&profile())?
        } else {
            store.delete_finished(&id)?
        }
    } else if let Some(key) = &args.key {
        store.delete_task(&id, key)?
    } else {
        return Err("give a KEY, --finished, or --session-all".into());
    };
    println!("removed {removed}");
    Ok(())
}

fn set(args: SetArgs) -> Res<()> {
    let s = args.session.resolve();
    let update = TaskUpdate {
        title: args.title,
        pct: args.pct,
        current: args.current,
        total: args.total,
        unit: args.unit,
        state: args.state,
        states: args.states.as_deref().map(store::split_states),
        note: args.note,
        pid: args.pid,
        stale_after: args.stale_after,
    };
    Store::open()?.set_task(&s, &args.key, &update)?;
    Ok(())
}

fn set_plan(args: PlanArgs) -> Res<()> {
    let done_when = args.done_when.filter(|d| !d.trim().is_empty());
    if args.kind != "ask" && done_when.is_none() {
        return Err("give --done-when: the observable condition that closes this session".into());
    }
    let s = session(args.session.as_deref(), None);
    let mut store = Store::open()?;
    store.set_plan(
        &s,
        &track::NewPlan {
            kind: args.kind,
            project: args.project.filter(|p| !p.trim().is_empty()),
            reference: args.reference.filter(|r| !r.trim().is_empty()),
            goal: args.goal,
            done_when,
        },
    )?;
    println!("{}", store.refresh_title(&s.id)?.unwrap_or_default());
    Ok(())
}

fn wait(args: WaitArgs) -> Res<()> {
    let id = session_id(args.session.as_deref());
    if Store::open()?.set_waiting(&id, Some(args.on.trim()))? == 0 {
        return Err("this session has no plan yet; run moveon plan first".into());
    }
    Ok(())
}

fn finish(args: FinishArgs, status: &str) -> Res<()> {
    let s = args.session.resolve();
    Store::open()?.finish_task(&s, &args.key, status, args.note.as_deref())?;
    Ok(())
}

fn exit_with(r: Res<()>) -> ExitCode {
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("moveon: {e}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Set(a) => exit_with(set(a)),
        Cmd::Done(a) => exit_with(finish(a, "done")),
        Cmd::Fail(a) => exit_with(finish(a, "failed")),
        Cmd::Cancel(a) => exit_with(finish(a, "cancelled")),
        Cmd::Run(a) => {
            let s = a.session.resolve();
            ExitCode::from(runner::run(a, s).clamp(0, 255) as u8)
        }
        Cmd::Watch(a) => {
            let s = a.session.resolve();
            ExitCode::from(runner::watch(a, s).clamp(0, 255) as u8)
        }
        Cmd::Poll(a) => {
            let s = a.session.resolve();
            ExitCode::from(runner::poll(a, s).clamp(0, 255) as u8)
        }
        Cmd::Rm(a) => exit_with(rm(a)),
        Cmd::Name(a) => exit_with(
            Store::open()
                .and_then(|mut st| st.touch(&session(a.session.as_deref(), Some(a.name))))
                .map_err(Into::into),
        ),
        Cmd::Plan(a) => exit_with(set_plan(a)),
        Cmd::Wait(a) => exit_with(wait(a)),
        Cmd::Hook => {
            if let Err(e) = hook::run() {
                eprintln!("moveon hook: {e}");
            }
            ExitCode::SUCCESS
        }
        Cmd::Ls(a) => exit_with(ls(a)),
        Cmd::Serve(a) => exit_with(server::serve(&a.host, a.port)),
        Cmd::Open => exit_with(launchd::open(&profile())),
        Cmd::Install(a) => exit_with(launchd::install(a.skills_dir, a.skill_only)),
        Cmd::Uninstall => exit_with(launchd::uninstall()),
    }
}
