use crate::plan;
use crate::store::{self, Session, Store};
use crate::util;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

pub const WORKING: &str = "working";
pub const NEEDS_YOU: &str = "needs_you";
pub const WAITING: &str = "waiting";
pub const DONE: &str = "done";

const CALLS_BEFORE_PLAN: i64 = 5;
const HINT_MAX: usize = 32;

#[derive(Default, Serialize)]
pub struct Track {
    pub kind: Option<String>,
    pub project: Option<String>,
    pub reference: Option<String>,
    pub goal: Option<String>,
    pub done_when: Option<String>,
    pub state: Option<String>,
    pub state_at: Option<f64>,
    pub waiting_on: Option<String>,
    pub title: Option<String>,
    pub user_title: Option<String>,
    pub ended_at: Option<f64>,
    pub hint: Option<String>,
    #[serde(skip)]
    pub calls: i64,
    #[serde(skip)]
    pub edits: i64,
    #[serde(skip)]
    pub pid: Option<i64>,
}

#[derive(Serialize)]
pub struct Phase {
    pub id: i64,
    pub subject: String,
    pub status: String,
}

pub struct NewPlan {
    pub kind: String,
    pub project: Option<String>,
    pub reference: Option<String>,
    pub goal: String,
    pub done_when: Option<String>,
}

impl Track {
    pub fn from_row(r: &Row) -> rusqlite::Result<Track> {
        Ok(Track {
            kind: r.get("kind")?,
            project: r.get("project")?,
            reference: r.get("reference")?,
            goal: r.get("goal")?,
            done_when: r.get("done_when")?,
            state: r.get("state")?,
            state_at: r.get("state_at")?,
            waiting_on: r.get("waiting_on")?,
            title: r.get("title")?,
            user_title: r.get("user_title")?,
            ended_at: r.get("ended_at")?,
            hint: r.get("hint")?,
            calls: r.get("calls")?,
            edits: r.get("edits")?,
            pid: r.get("pid")?,
        })
    }

    pub fn is_open(&self) -> bool {
        self.ended_at.is_none() && self.pid.is_some_and(util::pid_alive)
    }

    fn did_real_work(&self) -> bool {
        self.edits > 0 || self.calls >= CALLS_BEFORE_PLAN
    }

    pub fn is_ask(&self) -> bool {
        self.kind.as_deref() == Some("ask")
    }

    pub fn missing(&self, phases: &[Phase]) -> Option<Missing> {
        if !self.did_real_work() {
            None
        } else if self.goal.is_none() {
            Some(Missing::Plan)
        } else if !self.is_ask() && phases.is_empty() {
            Some(Missing::Phases)
        } else {
            None
        }
    }

    pub fn settled_state(&self, phases: &[Phase], background: bool) -> &'static str {
        if background {
            WORKING
        } else if self.waiting_on.is_some() {
            WAITING
        } else if self.goal.is_some() && (self.is_ask() || all_done(phases)) {
            DONE
        } else {
            NEEDS_YOU
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Missing {
    Plan,
    Phases,
}

fn all_done(phases: &[Phase]) -> bool {
    !phases.is_empty() && phases.iter().all(|p| p.status == "completed")
}

pub fn phases(conn: &Connection, session_id: &str) -> rusqlite::Result<Vec<Phase>> {
    conn.prepare_cached("SELECT id, subject, status FROM phases WHERE session_id = ?1 ORDER BY id")?
        .query_map([session_id], |r| {
            Ok(Phase {
                id: r.get(0)?,
                subject: r.get(1)?,
                status: r.get(2)?,
            })
        })?
        .collect()
}

impl Store {
    pub fn track(&self, id: &str) -> rusqlite::Result<Option<(Track, f64)>> {
        self.conn
            .query_row("SELECT * FROM sessions WHERE id = ?1", [id], |r| {
                Ok((Track::from_row(r)?, r.get("created_at")?))
            })
            .optional()
    }

    pub fn begin(&mut self, s: &Session, pid: i64) -> rusqlite::Result<()> {
        store::touch_session(&self.conn, s, store::now())?;
        self.conn.execute(
            "UPDATE sessions SET pid = ?2, ended_at = NULL, profile = ?3 WHERE id = ?1",
            params![s.id, pid, s.profile],
        )?;
        Ok(())
    }

    pub fn end(&mut self, id: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE sessions SET ended_at = ?2 WHERE id = ?1",
            params![id, store::now()],
        )?;
        Ok(())
    }

    pub fn set_plan(&mut self, s: &Session, p: &NewPlan) -> rusqlite::Result<()> {
        store::touch_session(&self.conn, s, store::now())?;
        self.conn.execute(
            "UPDATE sessions SET kind = ?2, reference = coalesce(?3, reference), goal = ?4, done_when = ?5,
               project = coalesce(?6, project) WHERE id = ?1",
            params![s.id, p.kind, p.reference, p.goal, p.done_when, p.project],
        )?;
        Ok(())
    }

    pub fn set_waiting(&mut self, id: &str, on: Option<&str>) -> rusqlite::Result<usize> {
        self.conn.execute(
            "UPDATE sessions SET waiting_on = ?2 WHERE id = ?1",
            params![id, on],
        )
    }

    pub fn set_state(&mut self, id: &str, state: &str) -> rusqlite::Result<()> {
        let t = store::now();
        self.conn.execute(
            "UPDATE sessions SET updated_at = ?3,
               state_at = CASE WHEN state IS ?2 THEN state_at ELSE ?3 END, state = ?2 WHERE id = ?1",
            params![id, state, t],
        )?;
        Ok(())
    }

    pub fn note_prompt(&mut self, id: &str, prompt: &str) -> rusqlite::Result<()> {
        let first_line = prompt
            .split_whitespace()
            .filter(|w| !w.contains("://"))
            .collect::<Vec<_>>()
            .join(" ");
        let hint = util::truncate_chars(&util::strip_ansi(&first_line), HINT_MAX);
        self.conn.execute(
            "UPDATE sessions SET hint = coalesce(hint, nullif(?2, '')),
               reference = CASE WHEN goal IS NULL THEN coalesce(reference, ?3) ELSE reference END
             WHERE id = ?1",
            params![id, hint, plan::find_reference(prompt)],
        )?;
        self.set_waiting(id, None)?;
        self.set_state(id, WORKING)
    }

    pub fn note_user_title(&mut self, id: &str, seen: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE sessions SET user_title = ?2 WHERE id = ?1 AND sent_title IS NOT ?2",
            params![id, seen],
        )?;
        Ok(())
    }

    pub fn mark_sent(&mut self, id: &str, title: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE sessions SET sent_title = ?2 WHERE id = ?1",
            params![id, title],
        )?;
        Ok(())
    }

    pub fn count_call(&mut self, id: &str, is_edit: bool) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE sessions SET calls = calls + 1, edits = edits + ?2 WHERE id = ?1",
            params![id, is_edit],
        )?;
        Ok(())
    }

    pub fn set_phase(
        &mut self,
        session_id: &str,
        id: i64,
        subject: Option<&str>,
        status: Option<&str>,
    ) -> rusqlite::Result<()> {
        if status == Some("deleted") {
            self.conn.execute(
                "DELETE FROM phases WHERE session_id = ?1 AND id = ?2",
                params![session_id, id],
            )?;
            return Ok(());
        }
        self.conn.execute(
            "INSERT INTO phases(session_id, id, subject, status, updated_at)
             VALUES(?1, ?2, coalesce(?3, 'Task ' || ?2), coalesce(?4, 'pending'), ?5)
             ON CONFLICT(session_id, id) DO UPDATE SET subject = coalesce(?3, phases.subject),
               status = coalesce(?4, phases.status), updated_at = ?5",
            params![session_id, id, subject, status, store::now()],
        )?;
        Ok(())
    }

    pub fn refresh_title(&mut self, id: &str) -> rusqlite::Result<Option<String>> {
        let Some((t, created_at)) = self.track(id)? else {
            return Ok(None);
        };
        let (Some(kind), Some(goal)) = (&t.kind, &t.goal) else {
            return Ok(None);
        };
        let phases = phases(&self.conn, id)?;
        let done = phases.iter().filter(|p| p.status == "completed").count();
        let title = plan::title(
            kind,
            t.reference.as_deref(),
            goal,
            done,
            phases.len(),
            &plan::short_date(created_at),
        );
        self.conn.execute(
            "UPDATE sessions SET title = ?2, name = ?2 WHERE id = ?1",
            params![id, title],
        )?;
        Ok(Some(title))
    }
}
