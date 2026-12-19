use crate::store::{Session, Store, TaskUpdate};
use crate::util;
use crate::{PollArgs, RunArgs, WatchArgs};
use std::io::{Read, Write};
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

const TAIL_KEEP: usize = 4000;
const PUSH_EVERY: Duration = Duration::from_secs(1);
const EXIT_GRACE: Duration = Duration::from_secs(2);

struct Reporter {
    store: Option<Store>,
    session: Session,
    key: String,
}

impl Reporter {
    fn new(session: Session, key: String) -> Reporter {
        Reporter {
            store: Store::open().ok(),
            session,
            key,
        }
    }

    fn reset(&mut self) {
        if let Some(s) = self.store.as_mut() {
            let _ = s.delete_task(&self.session.id, &self.key);
        }
    }

    fn set(&mut self, u: TaskUpdate) {
        if let Some(s) = self.store.as_mut() {
            let _ = s.set_task(&self.session, &self.key, &u);
        }
    }

    fn finish(&mut self, status: &str, note: Option<String>) {
        if let Some(s) = self.store.as_mut() {
            let _ = s.finish_task(&self.session, &self.key, status, note.as_deref());
        }
    }
}

fn pump<R: Read + Send + 'static>(mut src: R, to_stderr: bool, tx: Sender<Vec<u8>>) {
    thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match src.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let chunk = &buf[..n];
                    if to_stderr {
                        let mut e = std::io::stderr();
                        let _ = e.write_all(chunk).and_then(|_| e.flush());
                    } else {
                        let mut o = std::io::stdout();
                        let _ = o.write_all(chunk).and_then(|_| o.flush());
                    }
                    if tx.send(chunk.to_vec()).is_err() {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
}

fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

pub fn run(args: RunArgs, session: Session) -> i32 {
    let mut rep = Reporter::new(session, args.key);
    let title = args
        .title
        .unwrap_or_else(|| util::truncate_chars(&args.cmd.join(" "), 120));
    rep.reset();
    rep.set(TaskUpdate {
        title: Some(title),
        note: Some("starting".into()),
        stale_after: args.stale_after,
        ..Default::default()
    });

    let mut child = match Command::new(&args.cmd[0])
        .args(&args.cmd[1..])
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("progress: cannot start {}: {e}", args.cmd[0]);
            rep.finish("failed", Some(format!("cannot start: {e}")));
            return 127;
        }
    };
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_IGN);
    }
    let pid = child.id() as i64;
    rep.set(TaskUpdate {
        pid: Some(pid),
        ..Default::default()
    });

    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    if let Some(out) = child.stdout.take() {
        pump(out, false, tx.clone());
    }
    if let Some(err) = child.stderr.take() {
        pump(err, true, tx.clone());
    }
    drop(tx);

    let mut tail: Vec<u8> = Vec::new();
    let mut dirty = false;
    let mut last_push: Option<Instant> = None;
    let mut last_line = String::new();
    let mut saw_pct = false;
    let mut exited: Option<(ExitStatus, Instant)> = None;

    let mut push = |tail: &[u8], rep: &mut Reporter| {
        let text = String::from_utf8_lossy(tail);
        if let Some(line) = util::last_line(&text)
            && line != last_line
        {
            let pct = util::last_percent(&line);
            saw_pct |= pct.is_some();
            rep.set(TaskUpdate {
                pct,
                note: Some(line.clone()),
                pid: Some(pid),
                ..Default::default()
            });
            last_line = line;
        }
    };

    loop {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(chunk) => {
                tail.extend_from_slice(&chunk);
                if tail.len() > TAIL_KEEP * 2 {
                    tail.drain(..tail.len() - TAIL_KEEP);
                }
                dirty = true;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if dirty && last_push.is_none_or(|t| t.elapsed() >= PUSH_EVERY) {
            push(&tail, &mut rep);
            dirty = false;
            last_push = Some(Instant::now());
        }
        if exited.is_none()
            && let Ok(Some(st)) = child.try_wait()
        {
            exited = Some((st, Instant::now()));
        }
        if exited.is_some_and(|(_, at)| at.elapsed() >= EXIT_GRACE) {
            break;
        }
    }
    if dirty {
        push(&tail, &mut rep);
    }

    let status = match exited {
        Some((st, _)) => st,
        None => match child.wait() {
            Ok(st) => st,
            Err(e) => {
                rep.finish("failed", Some(format!("wait failed: {e}")));
                return 1;
            }
        },
    };
    let code = exit_code(status);
    if code == 0 {
        if saw_pct {
            rep.set(TaskUpdate {
                pct: Some(100.0),
                ..Default::default()
            });
        }
        rep.finish("done", None);
    } else if let Some(sig) = status.signal() {
        rep.finish("failed", Some(format!("killed by signal {sig}")));
    } else {
        rep.finish("failed", Some(format!("exit {code}")));
    }
    code
}

fn file_size(path: &str) -> f64 {
    std::fs::metadata(path)
        .map(|m| m.len() as f64)
        .unwrap_or(0.0)
}

pub fn watch(args: WatchArgs, session: Session) -> i32 {
    if args.file.is_none() && args.pid.is_none() {
        eprintln!("progress watch: give --file PATH, --pid PID, or both");
        return 2;
    }
    let mut rep = Reporter::new(session, args.key);
    let interval = Duration::from_secs_f64(args.interval.max(0.2));
    let idle = Duration::from_secs_f64(args.idle_timeout.max(1.0));
    let unit = args
        .unit
        .or_else(|| args.file.as_ref().map(|_| "bytes".to_string()));
    rep.reset();
    rep.set(TaskUpdate {
        title: args.title.or_else(|| {
            args.file
                .as_deref()
                .and_then(util::basename)
                .or_else(|| args.pid.map(|p| format!("process {p}")))
        }),
        note: args.note.clone(),
        current: args.file.as_deref().map(file_size),
        total: args.total,
        unit,
        pid: args.pid,
        ..Default::default()
    });

    let mut last_size: Option<f64> = None;
    let mut last_change = Instant::now();
    loop {
        let size = args.file.as_deref().map(file_size);
        match size {
            Some(sz) => {
                if last_size != Some(sz) {
                    last_size = Some(sz);
                    last_change = Instant::now();
                }
                rep.set(TaskUpdate {
                    current: Some(sz),
                    ..Default::default()
                });
                if args.total.is_some_and(|t| sz >= t) {
                    rep.finish("done", None);
                    return 0;
                }
            }
            None => rep.set(TaskUpdate {
                note: args.note.clone(),
                ..Default::default()
            }),
        }
        match args.pid {
            Some(pid) if !util::pid_alive(pid) => {
                let final_size = args.file.as_deref().map(file_size);
                if let Some(sz) = final_size {
                    rep.set(TaskUpdate {
                        current: Some(sz),
                        ..Default::default()
                    });
                }
                let short = match (final_size, args.total) {
                    (Some(sz), Some(total)) => sz < total,
                    _ => false,
                };
                if short {
                    rep.finish("failed", Some(format!("process {pid} exited")));
                    return 1;
                }
                rep.finish("done", None);
                return 0;
            }
            None if size.is_some() && last_change.elapsed() >= idle => {
                rep.finish(
                    "failed",
                    Some(format!(
                        "file unchanged for {}",
                        util::human_duration(idle.as_secs_f64())
                    )),
                );
                return 1;
            }
            _ => {}
        }
        thread::sleep(interval);
    }
}

#[derive(serde::Deserialize)]
struct ProbeReport {
    #[serde(flatten)]
    update: TaskUpdate,
    status: Option<String>,
    #[serde(default)]
    waiting: bool,
}

fn parse_probe(stdout: &str) -> Result<ProbeReport, String> {
    let line = stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .ok_or("probe printed nothing")?;
    if let Ok(pct) = line.trim_end_matches('%').trim().parse::<f64>() {
        return Ok(ProbeReport {
            update: TaskUpdate {
                pct: Some(pct.clamp(0.0, 100.0)),
                ..Default::default()
            },
            status: None,
            waiting: false,
        });
    }
    serde_json::from_str(line).map_err(|e| {
        format!(
            "bad probe output ({e}): {}",
            util::truncate_chars(line, 120)
        )
    })
}

fn run_probe(probe: &str) -> Result<ProbeReport, String> {
    let out = Command::new("sh")
        .arg("-c")
        .arg(probe)
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("cannot run probe: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let detail = util::last_line(&err).unwrap_or_default();
        return Err(format!("probe exit {}: {detail}", exit_code(out.status)));
    }
    parse_probe(&String::from_utf8_lossy(&out.stdout))
}

fn without_flag(args: Vec<String>, flag: &str, takes_value: bool) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut skip_next = false;
    for a in args {
        if skip_next {
            skip_next = false;
        } else if a == flag {
            skip_next = takes_value;
        } else if !(takes_value && a.starts_with(&format!("{flag}="))) {
            out.push(a);
        }
    }
    out
}

fn detach_self(session: &Session) -> i32 {
    detach_with(session, false)
}

fn detach_with(session: &Session, drop_stuck: bool) -> i32 {
    use std::os::unix::process::CommandExt;
    let Ok(exe) = std::env::current_exe() else {
        eprintln!("progress poll: cannot find own executable");
        return 1;
    };
    let mut args = without_flag(std::env::args().skip(1).collect(), "--detach", false);
    if drop_stuck {
        args = without_flag(args, "--stuck-after", true);
    }
    match Command::new(exe)
        .args(args)
        .env("PROGRESS_SESSION", &session.id)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
    {
        Ok(child) => {
            println!("polling in the background, pid {}", child.id());
            0
        }
        Err(e) => {
            eprintln!("progress poll: cannot detach: {e}");
            1
        }
    }
}

pub fn poll(args: PollArgs, session: Session) -> i32 {
    if args.detach {
        return detach_self(&session);
    }
    let mut rep = Reporter::new(session, args.key);
    let interval = Duration::from_secs_f64(args.interval.max(1.0));
    let own_pid = i64::from(std::process::id());
    rep.set(TaskUpdate {
        title: args.title.clone(),
        pid: Some(args.pid.unwrap_or(own_pid)),
        stale_after: Some((args.interval * 4.0).max(60.0)),
        ..Default::default()
    });
    let mut errors = 0u32;
    let mut last_reading: Option<String> = None;
    let mut unchanged = 0u32;
    loop {
        let worker_gone = args.pid.is_some_and(|p| !util::pid_alive(p));
        match run_probe(&args.probe) {
            Ok(report) => {
                errors = 0;
                let u = &report.update;
                let shown = |v: Option<f64>| v.map_or("-".to_string(), |x| x.to_string());
                let reading = format!(
                    "pct={} current={} total={} state={}",
                    shown(u.pct),
                    shown(u.current),
                    shown(u.total),
                    u.state.as_deref().unwrap_or("-")
                );
                if report.waiting || last_reading.as_ref() != Some(&reading) {
                    unchanged = 0;
                } else {
                    unchanged += 1;
                }
                last_reading = Some(reading.clone());
                if args.stuck_after.is_some_and(|n| n > 0 && unchanged >= n) {
                    println!(
                        "STUCK: task {} unchanged for {unchanged} probes ({} apart): {reading}",
                        rep.key,
                        util::human_duration(interval.as_secs_f64())
                    );
                    let handed_over = detach_with(&rep.session, true) == 0;
                    if !handed_over {
                        println!("could not hand over to a detached poller; tracking stopped");
                    }
                    return 3;
                }
                let mut update = report.update;
                update.pid = Some(args.pid.unwrap_or(own_pid));
                let note = update.note.clone();
                rep.set(update);
                if let Some(s @ ("done" | "failed" | "cancelled")) = report.status.as_deref() {
                    rep.finish(s, note);
                    return i32::from(s != "done");
                }
            }
            Err(e) => {
                errors += 1;
                if errors >= args.max_errors {
                    rep.finish("failed", Some(e));
                    return 1;
                }
                rep.set(TaskUpdate {
                    note: Some(format!("probe error {errors}/{}: {e}", args.max_errors)),
                    ..Default::default()
                });
            }
        }
        if worker_gone {
            rep.finish(
                "done",
                Some(format!("process {} exited", args.pid.unwrap_or_default())),
            );
            return 0;
        }
        thread::sleep(interval);
    }
}
