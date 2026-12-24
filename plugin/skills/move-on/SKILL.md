---
name: move-on
description: Put background work on the user's Move On board as a self-updating task. Use when starting anything that outlives the current reply: a background command, download, build, test or load run, multi-step job, Monitor, polling loop, or a watch on a PR, CI run or deploy.
---

# Move On board

The user watches every session's long-running work on a graph of projects, sessions and phases, so they never have to ask a session "how far along is it?". Each Claude Code session is one dot on the board, keyed by `$CLAUDE_CODE_SESSION_ID` automatically; each piece of work is a **task** inside that dot, addressed by a short kebab-case key you choose (`dl-models`, `pr-1234`, `test-run`).

Work and personal Claude accounts have separate boards: http://127.0.0.1:7777/work and http://127.0.0.1:7777/personal. The account comes from `$CLAUDE_CONFIG_DIR`, so a session lands on its own board by itself, and `moveon ls --all` lists that account only. When you point the user at the board, give the link for this session's account; `moveon open` opens it.

## One bar per small, automated unit of work

The user wants many small bars that each run from 0 to 100% and finish, not one big bar for a whole project.

- **Granular.** Give each concrete unit its own task: one download, one build, one batch, one migration step, one PR's CI run. Split a multi-step job into one task per step, and register the next step's task when that step starts. Prefer a fine-grained measure (files, rows, bytes, emails processed) over a handful of coarse milestones, so the bar moves smoothly.
- **Automated end to end.** Register a task only for work that will run to completion without the user. Never register, or leave running, a task whose next move is the user's decision or action: that wait is already known from the conversation. When work reaches a point where it needs the user, close its task (`moveon done KEY`) or remove it (`moveon rm KEY`), and start a new task once the user has decided and the work resumes.
- **Reaches 100%.** Shape every task so it ends at 100% and done (or failed) on its own, through `run`, `watch`, or a probe that prints `"status": "done"`. A task that would sit below 100% waiting on someone is the wrong task.

## Steps

1. **Plan the session** if it has no plan yet: `moveon plan`, as the session-start note describes. The plan names the session, and its phases come from TaskCreate. A background task here is a job under those phases, never a phase itself.
2. **Register the task as it starts, self-updating**, with the first form below that fits. The task is registered when `moveon ls` shows it.
3. **Let it update itself.** Every task must move on the board without you: its progress comes from the work (a wrapped command's output, a growing file, or a probe that measures the work's own evidence), never from you remembering to push a number. Reach for `moveon set` only for a one-off change a probe cannot see, such as a decision the user just made. A task that only you update goes stale whenever you are busy or the user is away.
4. **Close it**: `run`, `watch` and a probe that prints `"status":"done"` close the task themselves. Close it by hand (`moveon done KEY --note "<result>"` or `moveon fail KEY --note "<why>"`) only when nothing else will. A task is finished when the board shows it done or failed with a one-line result.

## Forms, all self-updating

- **A command you run**: wrap it, and the board gets the output tail, any `NN%` it prints, and done/failed from the exit code:
  `moveon run test-run --title "backend tests" -- pytest -q`
  Use this as the command you pass to Bash with `run_in_background`.
- **A file that grows** (downloads, exports): run in the background next to the download:
  `moveon watch dl-model --file ~/models/x.gguf --total 16.8G --pid <downloader pid> --title "PaintedFantasy Q5_K_M"`
- **Anything else: one step of a multi-step job, counted work, PRs, deploys, pipelines, work spread over several commands.** Write a small probe script that measures the work from its own evidence (output files, line counts, files on disk, `gh pr view --json`, a status endpoint) and prints one line: a bare percent, or a JSON object with any of `pct`, `current`, `total`, `unit`, `state`, `states`, `note`, `title`, plus `"status": "done"` (or `"failed"`) once the work is over. Then start a poller, which outlives your reply:
  `moveon poll trash-iitb --title "Trash 950 IITB emails" --interval 10s --stuck-after 12 --probe "python3 -I ~/scratch/probe.py"` (with Bash `run_in_background`)
  Keep the probe cheap and read-only (it runs every interval), put it in the scratchpad, and leave `note` out unless a short note helps; the user reads the bar, not prose. When the plan changes, edit the probe, not the board. Add `--pid <worker pid>` when one process does the work, so the poller finishes when it exits. After 5 failed probes in a row the task fails with the probe's error. Have the probe print `"waiting": true` only for a short wait on something outside the user, such as a rate limit or a queue; for a wait on the user, close the task instead.

## Get pinged when a task is stuck

Every poller you start sets `--stuck-after N`: when pct, current, total and state stay the same for N probes in a row, the poller prints a `STUCK:` line and exits with code 3, after handing tracking to a detached copy of itself so the board keeps updating. Start such a poller with Bash `run_in_background` and without `--detach`, so its exit reaches you as a task notification. That notification is the ping: look at the work, fix or restart what stalled, tell the user if they need to act, and start a new background poller with `--stuck-after` if you still want pings.

Choose N yourself from the work, as the number of probes that covers the longest quiet stretch the work can have when it is healthy, with some margin: N × interval is the alarm time. Examples: a download that reports every second, interval 10s and N 6 (a minute without bytes); a build or test step that can sit silent for 5 minutes, interval 30s and N 15; a CI run or deploy with 10-minute stages, interval 60s and N 15; an email or data job whose batches take a few minutes, interval 20s and N 15. Probes that print `"waiting": true` never count towards N.

`moveon set` stays for the rare one-off: `moveon set KEY --note "..."`, `--state`, `--pct N`. Add `--pid <pid>` whenever a specific process does the work: the board marks the task *process gone* if it dies without reporting.

`moveon --help` and `moveon <command> --help` list every option. Other agents and plain scripts report the same way, or with `curl -X POST -H 'Content-Type: application/json' -d '{"pct": 40, "note": "..."}' http://127.0.0.1:7777/api/tasks/<session>/<key>`. Anything started outside Claude Code counts as work: set `MOVEON_PROFILE=personal`, or add `"profile": "personal"` to the JSON, to put it on the personal board.
