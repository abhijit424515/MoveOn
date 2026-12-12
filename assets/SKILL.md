---
name: progress
description: Report background work to the user's local progress board (http://127.0.0.1:7777). Use when starting anything that outlives the current reply (a background command, download, build, test or load run, Monitor, polling loop, or a watch on a PR, CI run or deploy) and whenever its progress, state or outcome changes.
---

# Progress board

The user watches every session's long-running work on one page, so they never have to ask a session "how far along is it?". Each Claude Code session is one block on the board, keyed by `$CLAUDE_CODE_SESSION_ID` automatically; each piece of work is a **task** in that block, addressed by a short kebab-case key you choose (`dl-models`, `pr-1234`, `test-run`).

## Steps

1. **Name the block** once per session, before the first task: `progress name "<what this session is working on>"` (for example `"comic-audio pipeline"`).
2. **Register the task as it starts**, with the first form below that fits. The task is registered when `progress ls` shows it.
3. **Keep it live**: whenever you learn something new about the work (a percentage, a state change, a notable log line), push it with `progress set`. A running task with no update for 15 minutes shows as *stale*; pass `--stale-after 2h` for work that legitimately goes quiet longer.
4. **Close it** the moment you know the outcome: `progress done KEY --note "<result>"` or `progress fail KEY --note "<why>"`. A task is finished when the board shows it done or failed with a one-line result.

## Forms

- **A command you run**: wrap it, and the board gets the output tail, any `NN%` it prints, and done/failed from the exit code:
  `progress run test-run --title "backend tests" -- pytest -q`
  Use this as the command you pass to Bash with `run_in_background`.
- **A file that grows** (downloads, exports): run in the background next to the download:
  `progress watch dl-model --file ~/models/x.gguf --total 16.8G --pid <downloader pid> --title "PaintedFantasy Q5_K_M"`
- **Steps or states** (PR watch, deploy, pipeline stages): list every state once, then move `--state` along:
  `progress set pr-1234 --title "PR #1234 fix retries" --states "open,checks running,changes requested,approved,merged" --state "checks running"`
- **Counted work**: `progress set pages --title "Stage 1 vision" --current 3 --total 24 --unit pages --note "page 3: 4 panels"`
- **Anything else**: `progress set KEY --title "..." --note "..."`, adding `--pct N` when you can estimate it.

Add `--pid <pid>` to `set` whenever a specific process does the work: the board marks the task *process gone* if it dies without reporting.

`progress --help` and `progress <command> --help` list every option. Other agents and plain scripts report the same way, or with `curl -X POST -H 'Content-Type: application/json' -d '{"pct": 40, "note": "..."}' http://127.0.0.1:7777/api/tasks/<session>/<key>`.
