use crate::track::{self, Phase, Track};
use crate::util;
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SCHEMA: &str = "
PRAGMA synchronous=NORMAL;
CREATE TABLE IF NOT EXISTS sessions(
  id TEXT PRIMARY KEY, name TEXT, cwd TEXT, profile TEXT, created_at REAL, updated_at REAL,
  kind TEXT, project TEXT, reference TEXT, goal TEXT, done_when TEXT, state TEXT, state_at REAL, waiting_on TEXT,
  title TEXT, sent_title TEXT, user_title TEXT, hint TEXT, calls INTEGER NOT NULL DEFAULT 0, edits INTEGER NOT NULL DEFAULT 0,
  pid INTEGER, ended_at REAL);
CREATE TABLE IF NOT EXISTS phases(
  session_id TEXT NOT NULL, id INTEGER NOT NULL, subject TEXT NOT NULL, status TEXT NOT NULL, updated_at REAL,
  PRIMARY KEY(session_id, id));
CREATE TABLE IF NOT EXISTS tasks(
  session_id TEXT NOT NULL, key TEXT NOT NULL, title TEXT, pct REAL, current REAL, total REAL,
  unit TEXT, rate REAL, state TEXT, states TEXT, note TEXT, status TEXT NOT NULL DEFAULT 'running',
  pid INTEGER, stale_after REAL, created_at REAL, updated_at REAL, finished_at REAL,
  PRIMARY KEY(session_id, key));
";

const DEFAULT_STALE_AFTER: f64 = 900.0;

type PrevTask = (Option<f64>, Option<f64>, Option<f64>, Option<f64>);

pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn db_path() -> PathBuf {
    match util::env_nonempty("MOVEON_DB") {
        Some(p) => PathBuf::from(p),
        None => util::home().join(".local/share/moveon/moveon.db"),
    }
}

pub struct Session {
    pub id: String,
    pub name: Option<String>,
    pub fallback_name: String,
    pub cwd: Option<String>,
    pub profile: String,
}

#[derive(Default, Deserialize)]
pub struct TaskUpdate {
    pub title: Option<String>,
    pub pct: Option<f64>,
    pub current: Option<f64>,
    pub total: Option<f64>,
    pub unit: Option<String>,
    pub state: Option<String>,
    #[serde(default, deserialize_with = "states_from_json")]
    pub states: Option<Vec<String>>,
    pub note: Option<String>,
    pub pid: Option<i64>,
    pub stale_after: Option<f64>,
}

pub fn split_states(s: &str) -> Vec<String> {
    s.split(',')
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(String::from)
        .collect()
}

fn states_from_json<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<String>>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum States {
        List(Vec<String>),
        Csv(String),
    }
    Ok(Option::<States>::deserialize(d)?.map(|s| match s {
        States::List(v) => v,
        States::Csv(c) => split_states(&c),
    }))
}

#[derive(Serialize)]
pub struct Snapshot {
    pub now: f64,
    pub profiles: Vec<String>,
    pub sessions: Vec<SessionView>,
}

#[derive(Serialize)]
pub struct SessionView {
    pub id: String,
    pub name: String,
    pub cwd: Option<String>,
    pub profile: Option<String>,
    pub created_at: Option<f64>,
    pub updated_at: f64,
    #[serde(flatten)]
    pub track: Track,
    pub open: bool,
    pub phases: Vec<Phase>,
    pub tasks: Vec<TaskView>,
}

#[derive(Serialize)]
pub struct TaskView {
    pub session_id: String,
    pub key: String,
    pub title: Option<String>,
    pub pct: Option<f64>,
    pub current: Option<f64>,
    pub total: Option<f64>,
    pub unit: Option<String>,
    pub rate: Option<f64>,
    pub state: Option<String>,
    pub states: Option<Vec<String>>,
    pub note: Option<String>,
    pub status: String,
    pub pid: Option<i64>,
    pub stale_after: Option<f64>,
    pub created_at: f64,
    pub updated_at: f64,
    pub finished_at: Option<f64>,
    pub shown_status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eta_s: Option<f64>,
}

impl SessionView {
    fn has_running(&self) -> bool {
        self.tasks.iter().any(|t| t.shown_status == "running")
    }
}

fn shown_status(
    status: &str,
    pid: Option<i64>,
    updated_at: f64,
    stale_after: Option<f64>,
    t: f64,
) -> String {
    if status == "running" {
        if pid.is_some_and(|p| !util::pid_alive(p)) {
            return "orphaned".into();
        }
        if t - updated_at > stale_after.unwrap_or(DEFAULT_STALE_AFTER) {
            return "stale".into();
        }
    }
    status.into()
}

fn task_from_row(r: &Row, t: f64) -> rusqlite::Result<TaskView> {
    let states: Option<String> = r.get("states")?;
    let status: String = r.get("status")?;
    let pid: Option<i64> = r.get("pid")?;
    let updated_at: f64 = r.get::<_, Option<f64>>("updated_at")?.unwrap_or(t);
    let stale_after: Option<f64> = r.get("stale_after")?;
    let shown = shown_status(&status, pid, updated_at, stale_after, t);
    let rate: Option<f64> = r.get("rate")?;
    let current: Option<f64> = r.get("current")?;
    let total: Option<f64> = r.get("total")?;
    let eta_s = match (shown.as_str(), rate, current, total) {
        ("running", Some(rate), Some(cur), Some(tot)) if rate > 0.0 => {
            Some(((tot - cur) / rate).max(0.0))
        }
        _ => None,
    };
    Ok(TaskView {
        session_id: r.get("session_id")?,
        key: r.get("key")?,
        title: r.get("title")?,
        pct: r.get("pct")?,
        current,
        total,
        unit: r.get("unit")?,
        rate,
        state: r.get("state")?,
        states: states.and_then(|s| serde_json::from_str(&s).ok()),
        note: r.get("note")?,
        status,
        pid,
        stale_after,
        created_at: r.get::<_, Option<f64>>("created_at")?.unwrap_or(updated_at),
        updated_at,
        finished_at: r.get("finished_at")?,
        shown_status: shown,
        eta_s,
    })
}

pub fn touch_session(conn: &Connection, s: &Session, t: f64) -> rusqlite::Result<()> {
    let name = s.name.as_deref().unwrap_or(&s.fallback_name);
    conn.execute(
        "INSERT INTO sessions(id, name, cwd, profile, created_at, updated_at) VALUES(?1, ?2, ?3, ?4, ?5, ?5)
         ON CONFLICT(id) DO UPDATE SET updated_at = excluded.updated_at,
           name = CASE WHEN ?6 THEN excluded.name ELSE sessions.name END",
        params![s.id, name, s.cwd, s.profile, t, s.name.is_some()],
    )?;
    Ok(())
}

fn keep_seconds() -> f64 {
    util::env_nonempty("MOVEON_KEEP_HOURS")
        .and_then(|v| v.trim().parse::<f64>().ok())
        .unwrap_or(24.0)
        * 3600.0
}

pub struct Store {
    pub conn: Connection,
}

impl Store {
    pub fn open() -> rusqlite::Result<Store> {
        let path = db_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let conn = Connection::open(&path)?;
        conn.busy_timeout(Duration::from_secs(10))?;
        conn.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
        conn.execute_batch(SCHEMA)?;
        Ok(Store { conn })
    }

    pub fn touch(&mut self, s: &Session) -> rusqlite::Result<()> {
        touch_session(&self.conn, s, now())
    }

    pub fn set_task(&mut self, s: &Session, key: &str, u: &TaskUpdate) -> rusqlite::Result<()> {
        let t = now();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        touch_session(&tx, s, t)?;
        let prev: Option<PrevTask> = tx
            .query_row(
                "SELECT current, total, rate, updated_at FROM tasks WHERE session_id = ?1 AND key = ?2",
                params![s.id, key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let (prev_current, prev_total, prev_rate, prev_updated) = prev.unwrap_or_default();
        let mut pct = u.pct;
        let mut rate = None;
        if let Some(cur) = u.current {
            if pct.is_none()
                && let Some(total) = u.total.or(prev_total).filter(|v| *v > 0.0)
            {
                pct = Some((100.0 * cur / total).min(100.0));
            }
            if let (Some(pc), Some(pu)) = (prev_current, prev_updated) {
                let dt = t - pu;
                if dt >= 0.5 {
                    let inst = (cur - pc) / dt;
                    if inst >= 0.0 {
                        rate = Some(prev_rate.map_or(inst, |r| 0.7 * r + 0.3 * inst));
                    }
                }
            }
        }
        let states = u
            .states
            .as_ref()
            .and_then(|v| serde_json::to_string(v).ok());
        tx.execute(
            "INSERT INTO tasks(session_id, key, title, pct, current, total, unit, rate, state, states, note,
                               status, pid, stale_after, created_at, updated_at, finished_at)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 'running', ?12, ?13, ?14, ?14, NULL)
             ON CONFLICT(session_id, key) DO UPDATE SET
               title = coalesce(excluded.title, tasks.title),
               pct = coalesce(excluded.pct, tasks.pct),
               current = coalesce(excluded.current, tasks.current),
               total = coalesce(excluded.total, tasks.total),
               unit = coalesce(excluded.unit, tasks.unit),
               rate = coalesce(excluded.rate, tasks.rate),
               state = coalesce(excluded.state, tasks.state),
               states = coalesce(excluded.states, tasks.states),
               note = coalesce(excluded.note, tasks.note),
               pid = coalesce(excluded.pid, tasks.pid),
               stale_after = coalesce(excluded.stale_after, tasks.stale_after),
               status = 'running', finished_at = NULL, updated_at = excluded.updated_at",
            params![
                s.id, key, u.title, pct, u.current, u.total, u.unit, rate, u.state, states, u.note, u.pid,
                u.stale_after, t
            ],
        )?;
        tx.commit()
    }

    pub fn finish_task(
        &mut self,
        s: &Session,
        key: &str,
        status: &str,
        note: Option<&str>,
    ) -> rusqlite::Result<()> {
        let t = now();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        touch_session(&tx, s, t)?;
        tx.execute(
            "INSERT INTO tasks(session_id, key, note, status, created_at, updated_at, finished_at)
             VALUES(?1, ?2, ?3, ?4, ?5, ?5, ?5)
             ON CONFLICT(session_id, key) DO UPDATE SET
               status = excluded.status,
               note = coalesce(excluded.note, tasks.note),
               updated_at = excluded.updated_at,
               finished_at = excluded.finished_at,
               pct = CASE WHEN excluded.status = 'done' AND tasks.total IS NOT NULL THEN 100 ELSE tasks.pct END",
            params![s.id, key, note, status, t],
        )?;
        tx.commit()
    }

    pub fn delete_task(&mut self, session_id: &str, key: &str) -> rusqlite::Result<usize> {
        self.conn.execute(
            "DELETE FROM tasks WHERE session_id = ?1 AND key = ?2",
            params![session_id, key],
        )
    }

    pub fn delete_session(&mut self, session_id: &str) -> rusqlite::Result<usize> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let tasks = tx.execute("DELETE FROM tasks WHERE session_id = ?1", [session_id])?;
        tx.execute("DELETE FROM phases WHERE session_id = ?1", [session_id])?;
        let sessions = tx.execute("DELETE FROM sessions WHERE id = ?1", [session_id])?;
        tx.commit()?;
        Ok(tasks + sessions)
    }

    pub fn delete_finished(&mut self, session_id: &str) -> rusqlite::Result<usize> {
        self.conn.execute(
            "DELETE FROM tasks WHERE status != 'running' AND session_id = ?1",
            [session_id],
        )
    }

    pub fn delete_finished_in_profile(&mut self, profile: &str) -> rusqlite::Result<usize> {
        self.conn.execute(
            "DELETE FROM tasks WHERE status != 'running' AND session_id IN
               (SELECT id FROM sessions WHERE profile = ?1)",
            [profile],
        )
    }

    pub fn profiles(&self) -> rusqlite::Result<Vec<String>> {
        let mut found: BTreeSet<String> = self
            .conn
            .prepare_cached("SELECT DISTINCT profile FROM sessions WHERE profile IS NOT NULL")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for entry in std::fs::read_dir(util::home())
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(profile) = name.strip_prefix(".claude-")
                && entry.path().join("projects").is_dir()
            {
                found.insert(profile.to_string());
            }
        }
        found.remove(crate::DEFAULT_PROFILE);
        Ok(std::iter::once(crate::DEFAULT_PROFILE.to_string())
            .chain(found)
            .collect())
    }

    fn gc(&mut self, t: f64) -> rusqlite::Result<()> {
        let cutoff = t - keep_seconds();
        self.conn.execute(
            "DELETE FROM tasks WHERE finished_at IS NOT NULL AND finished_at < ?1",
            [cutoff],
        )?;
        self.conn.execute(
            "DELETE FROM sessions WHERE updated_at < ?1
               AND NOT EXISTS (SELECT 1 FROM tasks WHERE tasks.session_id = sessions.id)
               AND (pid IS NULL OR (ended_at < ?1 AND (goal IS NULL OR state = 'done')))",
            [cutoff],
        )?;
        self.conn.execute(
            "DELETE FROM phases WHERE NOT EXISTS (SELECT 1 FROM sessions WHERE sessions.id = phases.session_id)",
            [],
        )?;
        Ok(())
    }

    pub fn snapshot(&mut self, profile: Option<&str>) -> rusqlite::Result<Snapshot> {
        let t = now();
        self.gc(t)?;
        let mut sessions: Vec<SessionView> = self
            .conn
            .prepare_cached("SELECT * FROM sessions")?
            .query_map([], |r| {
                let id: String = r.get("id")?;
                let track = Track::from_row(r)?;
                Ok(SessionView {
                    name: r
                        .get::<_, Option<String>>("name")?
                        .unwrap_or_else(|| id.clone()),
                    id,
                    cwd: r.get("cwd")?,
                    profile: r.get("profile")?,
                    created_at: r.get("created_at")?,
                    updated_at: r.get::<_, Option<f64>>("updated_at")?.unwrap_or(0.0),
                    open: track.is_open(),
                    track,
                    phases: Vec::new(),
                    tasks: Vec::new(),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        for s in &mut sessions {
            s.phases = track::phases(&self.conn, &s.id)?;
        }
        let mut index: HashMap<String, usize> = sessions
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id.clone(), i))
            .collect();
        let mut stmt = self
            .conn
            .prepare_cached("SELECT * FROM tasks ORDER BY updated_at DESC")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let task = task_from_row(row, t)?;
            let i = *index.entry(task.session_id.clone()).or_insert_with(|| {
                sessions.push(SessionView {
                    id: task.session_id.clone(),
                    name: task.session_id.clone(),
                    cwd: None,
                    profile: Some(crate::DEFAULT_PROFILE.into()),
                    created_at: None,
                    updated_at: task.updated_at,
                    track: Track::default(),
                    open: false,
                    phases: Vec::new(),
                    tasks: Vec::new(),
                });
                sessions.len() - 1
            });
            sessions[i].tasks.push(task);
        }
        sessions.retain(|s| {
            (!s.tasks.is_empty() || s.track.pid.is_some())
                && profile.is_none_or(|p| s.profile.as_deref() == Some(p))
        });
        sessions.sort_by(|a, b| {
            b.has_running()
                .cmp(&a.has_running())
                .then(b.updated_at.total_cmp(&a.updated_at))
        });
        Ok(Snapshot {
            now: t,
            profiles: self.profiles()?,
            sessions,
        })
    }
}
