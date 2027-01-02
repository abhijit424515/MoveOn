# Move On

For people who find it hard to move on from a session. Every Claude Code session gets a goal, a name that says it, phases, and a condition that closes it, so an old terminal tab still tells you what it was for and whether you can close it. The same board shows long-running jobs: downloads, builds, test runs, PR watches.

![The Move On board: sessions grouped by project around a centre dot, with a list of how many need you, are ready to close or are working](assets/board.png)

- Board: http://127.0.0.1:7777/work and http://127.0.0.1:7777/personal, one page per Claude account (runs at login via launchd)
- Dark by default; the button at the top right switches to light and back, and the browser remembers the choice
- Store: SQLite (WAL) at `~/.local/share/moveon/moveon.db`, or `$MOVEON_DB`; finished tasks are dropped after 24 h (`$MOVEON_KEEP_HOURS`)
- One Rust binary (about 2.8 MB) with synchronous std code; the page is embedded in it

## Install

```bash
cargo install --path .    # ~/.cargo/bin/moveon
moveon install            # launchd agent
moveon open
```

The plugin brings the skill; for agents without it, `moveon install --skill-only --skills-dir DIR` writes the skill alone. `moveon uninstall` removes the launchd agent. The server logs to `~/.local/share/moveon/server.log`.

## The plugin

`plugin/` is a Claude Code plugin whose hooks call `moveon hook`:

```
/plugin marketplace add abhijit424515/MoveOn
/plugin install move-on@move-on
```

A session is named `fix::NEX-23042 release versions [2/4] 24Dec`: kind, ticket or pull request, goal, finished phases, start date. Claude writes the goal once with `moveon plan`; the rest is filled in. A name you type with `/rename` is kept.

| Hook | What it does |
|---|---|
| `SessionStart` | tells Claude how to plan the session |
| `UserPromptSubmit` | picks the ticket or PR out of the prompt, renames the session |
| `PostToolUse` | mirrors `TaskCreate` and `TaskUpdate` as phases, counts real work |
| `Stop` | sends Claude back once if it edited a file or made 5 tool calls without a plan and phases |
| `Notification`, `SessionEnd` | mark the session as needing you, or closed |

`moveon plan --kind ask` marks a question or discussion, which needs no phases. `moveon wait "review of #3081"` says that only an outside event is left. Headless runs (`claude -p`) and subagents are ignored.

Set `CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1` in the `env` of `settings.json`. Without it Claude Code overwrites the tab title within a second, and a new session's tab shows its name only from your second message.

```bash
cargo test
python3 -I integration-tests/test_hooks.py    # needs cargo build first
```

## Report

```bash
moveon name "comic-audio pipeline"                       # label this session's block
moveon run tests -- pytest -q                            # output tail, last NN%, done/failed from exit code
moveon watch dl --file model.gguf --total 16.8G --pid 4242
moveon poll job --probe ./probe.sh --interval 20s --detach   # updates itself from a probe until it reports done
moveon set pr-12 --states "open,checks,approved,merged" --state checks
moveon set pages --current 3 --total 24 --unit pages --note "page 3"
moveon done pages --note "24 pages in 11m"
moveon fail pr-12 --note "CI red"
moveon ls --all
moveon rm --finished
```

`--current` and `--total` take sizes such as `300M`, `16.8G`, `1.5GiB` (1024-based); `--stale-after` takes `90`, `90s`, `10m`, `2h`, `1d`.

`run` passes the command's output through, exits with its exit code, and pushes at most one update a second. `watch --file` finishes when the file reaches `--total`; without `--pid` it fails once the file stops growing for `--idle-timeout` (10m). With `--pid` it ends when that process exits, failed if the file is still short of `--total`.

`poll` runs `--probe` through `sh -c` every `--interval` (15s). The probe's last stdout line is a bare percent or a JSON object with any of `pct`, `current`, `total`, `unit`, `state`, `states`, `note`, `title`, and `status`; `"status": "done"`, `"failed"` or `"cancelled"` finishes the task. With `--pid` it finishes after that process exits; after `--max-errors` (5) failed probes in a row the task fails. `--detach` keeps it running after the command returns. `--stuck-after N` exits with code 3 and a `STUCK:` line once `pct`, `current`, `total` and `state` repeat for N probes in a row, after handing tracking to a detached copy of itself; a probe that prints `"waiting": true` resets the count. Run it in the background of whatever should hear about it.

Sessions are keyed by `$MOVEON_SESSION`, else `$CLAUDE_CODE_SESSION_ID`, else `terminal`. The block name comes from `moveon plan`, `moveon name`, `--session-name`, `$MOVEON_SESSION_NAME` or the working folder.

Accounts never mix. A session belongs to `$MOVEON_PROFILE`, else to the `$CLAUDE_CONFIG_DIR` folder name (`.claude-personal` is `personal`), else to `work`. Each account has its own page at `/<account>`, and `/` opens the one you last looked at. `moveon ls --all`, `moveon rm --finished --all-sessions` and `moveon open` stay inside the account they run in.

## Stale and process gone

A running task shows **stale** after 15 minutes without an update (`--stale-after` changes it per task), and **process gone** (`orphaned` in the API) when its `--pid` is no longer alive. Both are computed when the board is read; the stored status stays `running` until a later update or `done`/`fail`.

## HTTP

```bash
curl -X POST -H 'Content-Type: application/json' -d '{"pct": 40, "note": "halfway"}' http://127.0.0.1:7777/api/tasks/<session>/<key>
curl -X POST -H 'Content-Type: application/json' -d '{"note": "ok"}' http://127.0.0.1:7777/api/tasks/<session>/<key>/done   # or /fail, /cancel
curl -X DELETE http://127.0.0.1:7777/api/tasks/<session>/<key>
curl -X DELETE http://127.0.0.1:7777/api/sessions/<session>
curl -X DELETE http://127.0.0.1:7777/api/finished/<account>
curl http://127.0.0.1:7777/api/state/<account>
```

POST bodies take any task field (`title`, `pct`, `current`, `total`, `unit`, `state`, `states`, `note`, `pid`, `stale_after`) plus `session_name`, `cwd` and `profile`. POSTs without `Content-Type: application/json` get 415, and requests whose `Host` is not localhost get 403, so web pages cannot write to the board.

## Memory

Measured on macOS after 400 `/api/state` requests: 4.9 MB RSS, 2.5 MB `phys_footprint`.
