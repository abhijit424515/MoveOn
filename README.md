# progress

One local page that shows every long-running job on this machine, grouped by the session that started it: downloads, builds, test runs, monitors, PR watches. Any terminal, script or Claude Code session reports to it with the `progress` command, so you open one tab instead of asking each session how far along it is.

- Board: http://127.0.0.1:7777 (runs at login via launchd)
- Store: SQLite (WAL) at `~/.local/share/progress/progress.db`, or `$PROGRESS_DB`; finished tasks are dropped after 24 h (`$PROGRESS_KEEP_HOURS`)
- One Rust binary (about 2.8 MB) with synchronous std code; the page and the Claude Code skill are embedded in it

## Install

```bash
cargo install --path .    # ~/.cargo/bin/progress
progress install          # launchd agent + skill into $CLAUDE_CONFIG_DIR/skills/progress (else ~/.claude/skills)
progress open
```

`progress install --skill-only` writes only the skill, `progress uninstall` removes the launchd agent. The server logs to `~/.local/share/progress/server.log`.

## Report

```bash
progress name "comic-audio pipeline"                       # label this session's block
progress run tests -- pytest -q                            # output tail, last NN%, done/failed from exit code
progress watch dl --file model.gguf --total 16.8G --pid 4242
progress poll job --probe ./probe.sh --interval 20s --detach   # updates itself from a probe until it reports done
progress set pr-12 --states "open,checks,approved,merged" --state checks
progress set pages --current 3 --total 24 --unit pages --note "page 3"
progress done pages --note "24 pages in 11m"
progress fail pr-12 --note "CI red"
progress ls --all
progress rm --finished
```

`--current` and `--total` take sizes such as `300M`, `16.8G`, `1.5GiB` (1024-based); `--stale-after` takes `90`, `90s`, `10m`, `2h`, `1d`.

`run` passes the command's output through, exits with its exit code, and pushes at most one update a second. `watch --file` finishes when the file reaches `--total`; without `--pid` it fails once the file stops growing for `--idle-timeout` (10m). With `--pid` it ends when that process exits, failed if the file is still short of `--total`.

`poll` runs `--probe` through `sh -c` every `--interval` (15s). The probe's last stdout line is a bare percent or a JSON object with any of `pct`, `current`, `total`, `unit`, `state`, `states`, `note`, `title`, and `status`; `"status": "done"`, `"failed"` or `"cancelled"` finishes the task. With `--pid` it finishes after that process exits; after `--max-errors` (5) failed probes in a row the task fails. `--detach` keeps it running after the command returns. `--stuck-after N` exits with code 3 and a `STUCK:` line once `pct`, `current`, `total` and `state` repeat for N probes in a row, after handing tracking to a detached copy of itself; a probe that prints `"waiting": true` resets the count. Run it in the background of whatever should hear about it.

Sessions are keyed by `$PROGRESS_SESSION`, else `$CLAUDE_CODE_SESSION_ID`, else `terminal`. The block name comes from `progress name`, `--session-name`, `$PROGRESS_SESSION_NAME` or the working folder. The profile chip comes from `$PROGRESS_PROFILE` or the `$CLAUDE_CONFIG_DIR` folder name (`.claude-personal` shows as `personal`).

## Stale and process gone

A running task shows **stale** after 15 minutes without an update (`--stale-after` changes it per task), and **process gone** (`orphaned` in the API) when its `--pid` is no longer alive. Both are computed when the board is read; the stored status stays `running` until a later update or `done`/`fail`.

## HTTP

```bash
curl -X POST -H 'Content-Type: application/json' -d '{"pct": 40, "note": "halfway"}' http://127.0.0.1:7777/api/tasks/<session>/<key>
curl -X POST -H 'Content-Type: application/json' -d '{"note": "ok"}' http://127.0.0.1:7777/api/tasks/<session>/<key>/done   # or /fail, /cancel
curl -X DELETE http://127.0.0.1:7777/api/tasks/<session>/<key>
curl -X DELETE http://127.0.0.1:7777/api/sessions/<session>
curl -X DELETE http://127.0.0.1:7777/api/finished
curl http://127.0.0.1:7777/api/state
```

POST bodies take any task field (`title`, `pct`, `current`, `total`, `unit`, `state`, `states`, `note`, `pid`, `stale_after`) plus `session_name`, `cwd` and `profile`. POSTs without `Content-Type: application/json` get 415, and requests whose `Host` is not localhost get 403, so web pages cannot write to the board.

## Memory

Measured on macOS after 400 `/api/state` requests: 4.9 MB RSS, 2.5 MB `phys_footprint`.
