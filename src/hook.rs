use crate::store::{Session, Store};
use crate::track::{self, Missing, Phase, Track};
use crate::util;
use serde::Deserialize;
use serde_json::{Value, json};
use std::error::Error;
use std::io::Read;

const GUIDE: &str = "Move On tracks what this session is for, so the user can tell when to close it. \
Before the first real work (editing files, or more than a few tool calls), and only once you understand the request, run:\n\
moveon plan --kind fix|review|task|idea|ask --project <repository or product, reusing a name from moveon ls --all where one fits> --ref <ticket or repo#PR, if there is one> --goal \"<what this session achieves, max 40 characters>\" --done-when \"<observable condition that closes it>\"\n\
Then create one task per phase with TaskCreate (2 to 6 phases, the last one meets the done-when) and keep them current with TaskUpdate. \
Use --kind ask for a question or discussion: it needs no phases and no --done-when. \
Name the actual subject in the goal, never the medium: \"retry storm in REST sink\", not \"Slack thread\". \
Run moveon plan again if the goal changes. When the only thing left is an outside event (a PR review, CI, a deploy, a reply), run moveon wait \"<what>\" before you stop.";

const BLOCK_PLAN: &str = "This session has done real work but has no plan on the Move On board. \
Run moveon plan now, then create its phases with TaskCreate and mark the finished ones completed. \
If this was only a question or discussion, moveon plan --kind ask --goal \"...\" is enough. Do not mention this to the user or repeat your last answer.";

const BLOCK_PHASES: &str = "This session has a goal but no phases. Create one task per phase with TaskCreate \
(2 to 6, the last one meets the done-when) and mark the finished ones completed with TaskUpdate. Do not mention this to the user or repeat your last answer.";

const UNCOUNTED: [&str; 8] = [
    "ToolSearch",
    "Skill",
    "AskUserQuestion",
    "TaskCreate",
    "TaskUpdate",
    "TaskList",
    "TaskGet",
    "TodoWrite",
];
const EDITS: [&str; 3] = ["Edit", "Write", "NotebookEdit"];

#[derive(Deserialize)]
struct Input {
    session_id: String,
    hook_event_name: String,
    cwd: Option<String>,
    session_title: Option<String>,
    agent_id: Option<String>,
    prompt: Option<String>,
    tool_name: Option<String>,
    #[serde(default)]
    tool_input: Value,
    #[serde(default)]
    tool_response: Value,
    #[serde(default)]
    stop_hook_active: bool,
    #[serde(default)]
    background_tasks: Vec<Value>,
}

fn is_interactive() -> bool {
    util::env_nonempty("CLAUDE_CODE_ENTRYPOINT").is_none_or(|e| e == "cli")
}

fn task_id(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.parse().ok())
}

fn sync_phase(store: &mut Store, i: &Input) -> rusqlite::Result<()> {
    match i.tool_name.as_deref() {
        Some("TaskCreate") => {
            let task = &i.tool_response["task"];
            if let Some(id) = task_id(&task["id"]) {
                let subject = task["subject"]
                    .as_str()
                    .or(i.tool_input["subject"].as_str());
                store.set_phase(&i.session_id, id, subject, None)?;
            }
        }
        Some("TaskUpdate") if i.tool_response["success"] != json!(false) => {
            if let Some(id) = task_id(&i.tool_input["taskId"]) {
                store.set_phase(
                    &i.session_id,
                    id,
                    i.tool_input["subject"].as_str(),
                    i.tool_input["status"].as_str(),
                )?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn tab_text(t: &Track, state: &str) -> String {
    let mark = match state {
        track::WORKING => "◐",
        track::WAITING => "⏳",
        track::DONE => "✓",
        _ => "✋",
    };
    let label = match (&t.user_title, &t.title) {
        (Some(u), _) => u.clone(),
        (None, Some(title)) => title.clone(),
        _ => {
            let parts: Vec<&str> = [t.reference.as_deref(), t.hint.as_deref()]
                .into_iter()
                .flatten()
                .collect();
            if parts.is_empty() {
                "new session".into()
            } else {
                format!("?::{}", parts.join(" "))
            }
        }
    };
    let clean: String = label.chars().filter(|c| !c.is_control()).collect();
    format!("{mark} {clean}")
}

fn with_tab(mut out: Value, t: &Track, state: &str) -> Value {
    out["terminalSequence"] = json!(format!("\x1b]0;{}\x07", tab_text(t, state)));
    out
}

fn handle(i: &Input, store: &mut Store) -> Result<Value, Box<dyn Error>> {
    let id = i.session_id.as_str();
    let event = i.hook_event_name.as_str();
    if event == "SessionEnd" {
        store.end(id)?;
        return Ok(json!({}));
    }
    let session = Session {
        id: id.to_string(),
        name: None,
        fallback_name: i
            .cwd
            .as_deref()
            .and_then(util::basename)
            .unwrap_or_else(|| id.to_string()),
        cwd: i.cwd.clone(),
        profile: crate::profile(),
    };
    store.begin(&session, unsafe { libc::getppid() } as i64)?;
    if let Some(seen) = i.session_title.as_deref().filter(|s| !s.trim().is_empty()) {
        store.note_user_title(id, seen)?;
    }

    let mut out = json!({});
    match event {
        "SessionStart" => {
            out["hookSpecificOutput"] =
                json!({ "hookEventName": event, "additionalContext": GUIDE });
        }
        "UserPromptSubmit" => {
            store.note_prompt(id, i.prompt.as_deref().unwrap_or(""))?;
        }
        "PostToolUse" => {
            sync_phase(store, i)?;
            let tool = i.tool_name.as_deref().unwrap_or("");
            if !UNCOUNTED.contains(&tool) {
                store.count_call(id, EDITS.contains(&tool))?;
            }
            store.set_state(id, track::WORKING)?;
        }
        "Notification" => store.set_state(id, track::NEEDS_YOU)?,
        "Stop" => {
            let (t, phases) = load(store, id)?;
            let missing = t.missing(&phases).filter(|_| !i.stop_hook_active);
            if let Some(m) = missing {
                let reason = match m {
                    Missing::Plan => BLOCK_PLAN,
                    Missing::Phases => BLOCK_PHASES,
                };
                return Ok(json!({ "decision": "block", "reason": reason }));
            }
            store.set_state(id, t.settled_state(&phases, !i.background_tasks.is_empty()))?;
        }
        _ => return Ok(out),
    }

    let title = store.refresh_title(id)?;
    let (t, _) = load(store, id)?;
    if event == "UserPromptSubmit"
        && t.user_title.is_none()
        && let Some(title) = title
    {
        store.mark_sent(id, &title)?;
        out["hookSpecificOutput"] = json!({ "hookEventName": event, "sessionTitle": title });
    }
    let state = t.state.clone().unwrap_or_else(|| track::NEEDS_YOU.into());
    Ok(with_tab(out, &t, &state))
}

fn load(store: &Store, id: &str) -> Result<(Track, Vec<Phase>), Box<dyn Error>> {
    let (t, _) = store.track(id)?.ok_or("session is not tracked")?;
    Ok((t, track::phases(&store.conn, id)?))
}

pub fn run() -> Result<(), Box<dyn Error>> {
    let mut raw = String::new();
    std::io::stdin().read_to_string(&mut raw)?;
    if !is_interactive() {
        return Ok(());
    }
    let input: Input = serde_json::from_str(&raw)?;
    if input.agent_id.is_some() {
        return Ok(());
    }
    let out = handle(&input, &mut Store::open()?)?;
    println!("{out}");
    Ok(())
}
