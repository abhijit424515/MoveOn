import json
import os
import socket
import subprocess
import tempfile
import time
import unittest
import urllib.error
import urllib.request
from pathlib import Path

BIN = os.environ.get(
    "MOVEON_BIN", str(Path(__file__).resolve().parent.parent / "target/debug/moveon")
)
SID = "11111111-2222-3333-4444-555555555555"


class HookTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.env = {
            "HOME": self.tmp.name,
            "PATH": os.environ["PATH"],
            "MOVEON_DB": f"{self.tmp.name}/t.db",
            "CLAUDE_CODE_SESSION_ID": SID,
            "CLAUDE_CODE_ENTRYPOINT": "cli",
        }

    def cli(self, *args, ok=True, **env):
        p = subprocess.run(
            [BIN, *args], env={**self.env, **env}, capture_output=True, text=True
        )
        self.assertEqual(p.returncode == 0, ok, p.stderr)
        return p.stdout if ok else p.stderr

    def hook(self, event, env=None, **fields):
        body = {"session_id": SID, "hook_event_name": event, "cwd": "/tmp/x", **fields}
        p = subprocess.run(
            [BIN, "hook"],
            env={**self.env, **(env or {})},
            input=json.dumps(body),
            capture_output=True,
            text=True,
        )
        self.assertEqual((p.returncode, p.stderr), (0, ""))
        return json.loads(p.stdout) if p.stdout.strip() else None

    def tool(self, name, tool_input=None, response=None, **extra):
        return self.hook(
            "PostToolUse",
            tool_name=name,
            tool_input=tool_input or {},
            tool_response=response or {},
            **extra,
        )

    def add_phase(self, n, subject):
        self.tool(
            "TaskCreate",
            {"subject": subject},
            {"task": {"id": str(n), "subject": subject}},
        )

    def move_phase(self, n, status):
        self.tool("TaskUpdate", {"taskId": str(n), "status": status}, {"success": True})

    def state(self):
        return json.loads(self.cli("ls", "--json", "--all"))["sessions"][0]

    def plan(self, kind="fix", goal="release versions", done="PR merged"):
        extra = ["--done-when", done] if done else []
        return self.cli("plan", "--kind", kind, "--goal", goal, *extra).strip()

    def test_name_follows_goal_and_phases(self):
        self.hook("SessionStart", source="startup")
        self.hook("UserPromptSubmit", prompt="please fix NEX-23042")
        title = self.plan()
        self.assertRegex(
            title, r"^fix::NEX-23042 release versions \d{1,2}[A-Z][a-z]{2}$"
        )
        self.add_phase(1, "Reproduce")
        self.add_phase(2, "Fix")
        self.move_phase(1, "completed")
        out = self.hook("UserPromptSubmit", prompt="go on")
        name = out["hookSpecificOutput"]["sessionTitle"]
        self.assertIn("NEX-23042 release versions [1/2] ", name)
        self.assertEqual(out["terminalSequence"], f"\x1b]0;◐ {name}\x07")

    def test_work_without_plan_is_sent_back_once(self):
        self.hook("UserPromptSubmit", prompt="change it")
        self.tool("Edit")
        out = self.hook("Stop", stop_hook_active=False)
        self.assertEqual(out["decision"], "block")
        self.assertIn("moveon plan", out["reason"])
        self.assertNotIn("decision", self.hook("Stop", stop_hook_active=True))
        self.plan()
        self.assertIn(
            "TaskCreate", self.hook("Stop", stop_hook_active=False)["reason"]
        )
        self.add_phase(1, "Fix")
        self.assertNotIn("decision", self.hook("Stop", stop_hook_active=False))

    def test_small_talk_and_questions_are_left_alone(self):
        self.hook("UserPromptSubmit", prompt="what is a mutex?")
        self.tool("Read")
        self.assertNotIn("decision", self.hook("Stop"))
        for _ in range(6):
            self.tool("Bash")
        self.assertEqual(self.hook("Stop")["decision"], "block")
        self.plan(kind="ask", goal="what a mutex is", done=None)
        self.assertNotIn("decision", self.hook("Stop"))
        self.assertEqual(self.state()["state"], "done")

    def test_states(self):
        self.hook("UserPromptSubmit", prompt="x")
        self.assertEqual(self.state()["state"], "working")
        self.plan()
        self.add_phase(1, "Fix")
        self.hook("Stop")
        self.assertEqual(self.state()["state"], "needs_you")
        self.cli("wait", "review of #1")
        self.hook("Stop")
        self.assertEqual(self.state()["state"], "waiting")
        self.hook("UserPromptSubmit", prompt="merged")
        self.assertIsNone(self.state()["waiting_on"])
        self.hook("Stop", background_tasks=[{"id": "b1"}])
        self.assertEqual(self.state()["state"], "working")
        self.hook("Notification", notification_type="permission_prompt")
        self.assertEqual(self.state()["state"], "needs_you")
        self.move_phase(1, "completed")
        self.hook("Stop")
        self.assertEqual(self.state()["state"], "done")
        self.assertTrue(self.state()["open"])
        self.hook("SessionEnd", reason="prompt_input_exit")
        self.assertFalse(self.state()["open"])

    def test_typed_name_is_kept(self):
        self.hook("UserPromptSubmit", prompt="x")
        self.plan()
        out = self.hook("UserPromptSubmit", prompt="y", session_title="merge-train")
        self.assertNotIn("hookSpecificOutput", out)
        self.assertIn("merge-train", out["terminalSequence"])

    def test_own_name_is_not_mistaken_for_a_typed_one(self):
        self.hook("UserPromptSubmit", prompt="x")
        self.plan()
        given = self.hook("UserPromptSubmit", prompt="y")["hookSpecificOutput"][
            "sessionTitle"
        ]
        self.tool("Read", session_title=given)
        self.add_phase(1, "Fix")
        out = self.hook("UserPromptSubmit", prompt="z", session_title=given)
        self.assertIn("[0/1]", out["hookSpecificOutput"]["sessionTitle"])

    def test_headless_runs_and_subagents_are_ignored(self):
        self.assertIsNone(
            self.hook("Stop", env={"CLAUDE_CODE_ENTRYPOINT": "sdk-cli"})
        )
        self.assertIsNone(self.tool("Edit", agent_id="a1"))
        self.assertEqual(json.loads(self.cli("ls", "--json", "--all"))["sessions"], [])

    def test_deleted_phase_leaves_the_count(self):
        self.hook("UserPromptSubmit", prompt="x")
        self.plan()
        self.add_phase(1, "A")
        self.add_phase(2, "B")
        self.move_phase(2, "deleted")
        self.assertEqual([p["subject"] for p in self.state()["phases"]], ["A"])

    def test_project_survives_a_new_goal(self):
        self.hook("UserPromptSubmit", prompt="x")
        self.cli("plan", "--kind", "ask", "--project", "bullet", "--goal", "a")
        self.cli("plan", "--kind", "ask", "--goal", "b")
        self.assertEqual(
            (self.state()["project"], self.state()["goal"]), ("bullet", "b")
        )

    def start_board(self):
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            port = s.getsockname()[1]
        p = subprocess.Popen(
            [BIN, "serve", "--port", str(port)],
            env=self.env,
            stderr=subprocess.DEVNULL,
        )
        self.addCleanup(p.wait)
        self.addCleanup(p.kill)
        url = f"http://127.0.0.1:{port}"
        for _ in range(100):
            try:
                urllib.request.urlopen(url).close()
                return url
            except urllib.error.URLError:
                time.sleep(0.05)
        self.fail("board did not start")

    def test_accounts_never_mix(self):
        personal = {"CLAUDE_CONFIG_DIR": f"{self.tmp.name}/.claude-personal"}
        other = {**personal, "CLAUDE_CODE_SESSION_ID": "personal-1"}
        self.hook("UserPromptSubmit", prompt="x")
        self.cli("plan", "--kind", "ask", "--goal", "work thing")
        self.cli("set", "w", "--pct", "5")
        self.cli("done", "w")
        self.hook("UserPromptSubmit", env=other, session_id="personal-1", prompt="y")
        self.cli("plan", "--kind", "ask", "--goal", "home thing", **other)
        self.cli("set", "h", "--pct", "5", **other)
        self.cli("done", "h", **other)

        def goals(**env):
            out = json.loads(self.cli("ls", "--json", "--all", **env))
            return [s["goal"] for s in out["sessions"]]

        self.assertEqual(goals(), ["work thing"])
        self.assertEqual(goals(**other), ["home thing"])

        url = self.start_board()

        def board(profile):
            with urllib.request.urlopen(f"{url}/api/state/{profile}") as r:
                return json.load(r)

        for profile, goal in (("work", "work thing"), ("personal", "home thing")):
            state = board(profile)
            self.assertEqual([s["goal"] for s in state["sessions"]], [goal])
            self.assertEqual(state["profiles"], ["work", "personal"])
            with urllib.request.urlopen(f"{url}/{profile}") as r:
                self.assertEqual(r.status, 200)
        for path in ("nobody", "api/state"):
            with self.assertRaises(urllib.error.HTTPError) as e:
                urllib.request.urlopen(f"{url}/{path}")
            e.exception.close()

        self.cli("rm", "--finished", "--all-sessions", **other)
        self.assertEqual(board("personal")["sessions"][0]["tasks"], [])
        self.assertEqual(len(board("work")["sessions"][0]["tasks"]), 1)

    def test_plan_input_is_checked(self):
        self.assertIn(
            "done-when", self.cli("plan", "--kind", "fix", "--goal", "x", ok=False)
        )
        self.cli("plan", "--kind", "ask", "--goal", "x" * 41, ok=False)


if __name__ == "__main__":
    unittest.main()
