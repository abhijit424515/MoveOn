---
name: progress
description: Report background work to the user's local progress board (http://127.0.0.1:7777) as self-updating tasks. Use when starting anything that outlives the current reply (a background command, download, build, test or load run, multi-step job, Monitor, polling loop, or a watch on a PR, CI run or deploy): register it so its progress updates itself from the work, not from manual pushes.
---

# Progress board

The user watches every session's long-running work on one page, so they never have to ask a session "how far along is it?". Each Claude Code session is one block on the board, keyed by `$CLAUDE_CODE_SESSION_ID` automatically; each piece of work is a **task** in that block, addressed by a short kebab-case key you choose (`dl-models`, `pr-1234`, `test-run`).

## Steps

1. **Name the block** once per session, before the first task: `progress name "<what this session is working on>"` (for example `"comic-audio pipeline"`).
2. **Register the task as it starts, self-updating**, with the first form below that fits. The task is registered when `progress ls` shows it.
3. **Let it update itself.** Every task must move on the board without you: its progress comes from the work (a wrapped command's output, a growing file, or a probe that measures the work's own evidence), never from you remembering to push a number. Reach for `progress set` only for a one-off change a probe cannot see, such as a decision the user just made. A task that only you update goes stale whenever you are busy or the user is away.
4. **Close it**: `run`, `watch` and a probe that prints `"status":"done"` close the task themselves. Close it by hand (`progress done KEY --note "<result>"` or `progress fail KEY --note "<why>"`) only when nothing else will. A task is finished when the board shows it done or failed with a one-line result.

## Forms, all self-updating

- **A command you run**: wrap it, and the board gets the output tail, any `NN%` it prints, and done/failed from the exit code:
  `progress run test-run --title "backend tests" -- pytest -q`
  Use this as the command you pass to Bash with `run_in_background`.
- **A file that grows** (downloads, exports): run in the background next to the download:
  `progress watch dl-model --file ~/models/x.gguf --total 16.8G --pid <downloader pid> --title "PaintedFantasy Q5_K_M"`
- **Anything else: multi-step jobs, counted work, PRs, deploys, pipelines, work spread over several commands.** Write a small probe script that measures the work from its own evidence (output files, line counts, files on disk, `gh pr view --json`, a status endpoint) and prints one line: a bare percent, or a JSON object with any of `pct`, `current`, `total`, `unit`, `state`, `states`, `note`, `title`, plus `"status": "done"` (or `"failed"`) once the work is over. Then start a detached poller, which outlives your reply:
  `progress poll gmail-cleanup --title "Gmail cleanup" --interval 20s --detach --probe "python3 -I ~/scratch/probe.py"`
  Keep the probe cheap and read-only (it runs every interval), put it in the scratchpad, and make it print a `note` that says what is happening now and what the work is waiting on, for example a decision from the user. When the plan changes, edit the probe, not the board. Add `--pid <worker pid>` when one process does the work, so the poller finishes when it exits. After 5 failed probes in a row the task fails with the probe's error.

`progress set` stays for the rare one-off: `progress set KEY --note "..."`, `--state`, `--pct N`. Add `--pid <pid>` whenever a specific process does the work: the board marks the task *process gone* if it dies without reporting.

`progress --help` and `progress <command> --help` list every option. Other agents and plain scripts report the same way, or with `curl -X POST -H 'Content-Type: application/json' -d '{"pct": 40, "note": "..."}' http://127.0.0.1:7777/api/tasks/<session>/<key>`.
