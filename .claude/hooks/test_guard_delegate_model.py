"""Delegation to unapproved models is blocked; inherited models and unrelated calls are not."""
import importlib.util
import json
import pathlib
import subprocess
import sys
import unittest

spec = importlib.util.spec_from_file_location(
    "guard", pathlib.Path(__file__).with_name("guard-delegate-model.py"))
guard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guard)


def delegate(model, role="implementation"):
    """Builds a T3 delegate_task input."""
    return {"task": "x", "role": role, "target": {"model": model}}


def agent(model):
    """Builds a Claude Agent input."""
    return {"description": "x", "prompt": "x", "model": model}


class GuardDelegateModel(unittest.TestCase):
    def assert_blocked(self, tool_input, env=None):
        self.assertIsNotNone(guard.denial(tool_input, env or {}), (tool_input, env))

    def assert_allowed(self, tool_input, env=None):
        self.assertIsNone(guard.denial(tool_input, env or {}), (tool_input, env))

    def test_default_allows_approved_models(self):
        for model in ["gpt-6.2-sol", "claude-opus-5-6", "opus", "sonnet"]:
            self.assert_allowed(delegate(model))
            self.assert_allowed(delegate(model, "review"))
            self.assert_allowed(agent(model))

    def test_neon_needs_opt_in(self):
        for model in ["gemini-4-neon", "Gemini-4-Pro", "NEON"]:
            for call in [delegate(model), agent(model)]:
                self.assert_blocked(call)
                self.assert_blocked(call, {guard.ALLOW_NEON: "0"})
                self.assert_blocked(call, {guard.ALLOW_ASTRA_REVIEW: "1"})
                self.assert_allowed(call, {guard.ALLOW_NEON: "1"})

    def test_astra_reviews_need_opt_in(self):
        for model, role in [("gpt-6.3-astra", "review"), ("GPT-6.3-Astra", "Review")]:
            self.assert_blocked(delegate(model, role))
            self.assert_blocked(delegate(model, role), {guard.ALLOW_NEON: "1"})
            self.assert_allowed(delegate(model, role), {guard.ALLOW_ASTRA_REVIEW: "1"})
        for role in ["design", "implementation", None]:
            self.assert_allowed(delegate("gpt-6.3-astra", role))
        self.assert_allowed(agent("gpt-6.3-astra"))

    def test_banned_families_ignore_narrow_opt_ins(self):
        opt_ins = {guard.ALLOW_NEON: "1", guard.ALLOW_ASTRA_REVIEW: "1"}
        for model in ["fable", "claude-fable-5-2", "haiku", "Claude-HAIKU-5-5"]:
            for call in [delegate(model), agent(model)]:
                self.assert_blocked(call)
                self.assert_blocked(call, opt_ins)
                self.assert_blocked(call, {guard.UNRESTRICTED: "0"})

    def test_unrestricted_allows_everything(self):
        env = {guard.UNRESTRICTED: "1", guard.ALLOWLIST: "opus"}
        for model in ["claude-fable-5-2", "haiku", "gemini-4-neon", "gpt-6.3-astra"]:
            self.assert_allowed(delegate(model, "review"), env)
            self.assert_allowed(agent(model), env)

    def test_allowlist_replaces_default_rules(self):
        env = {guard.ALLOWLIST: " Opus, gemini-4-neon ,,"}
        for model in ["claude-opus-5-6", "OPUS", "Gemini-4-Neon"]:
            self.assert_allowed(delegate(model, "review"), env)
            self.assert_allowed(agent(model), env)
        opt_ins = {guard.ALLOW_NEON: "1", guard.ALLOW_ASTRA_REVIEW: "1"}
        for model in ["gpt-6.2-sol", "sonnet", "gemini-4-pro", "gpt-6.3-astra"]:
            self.assert_blocked(delegate(model), env)
            self.assert_blocked(agent(model), env | opt_ins)

    def test_allowlist_message_names_list_and_model(self):
        reason = guard.denial(delegate("gpt-6.2-sol"),
                              {guard.ALLOWLIST: "opus,claude-opus-5-6"})
        for text in [guard.ALLOWLIST, "opus, claude-opus-5-6", "gpt-6.2-sol"]:
            self.assertIn(text, reason)

    def test_blank_allowlist_allows_no_named_model(self):
        for value in ["", " , "]:
            for model in ["gpt-6.2-sol", "sonnet", "gemini-4-neon"]:
                self.assert_blocked(delegate(model), {guard.ALLOWLIST: value})
                self.assert_blocked(agent(model), {guard.ALLOWLIST: value})

    def test_inherited_model_is_allowed(self):
        for env in [{}, {guard.ALLOWLIST: "opus"}, {guard.ALLOWLIST: ""}]:
            for call in [{}, {"task": "neon haiku", "role": "review"}, {"target": None},
                         {"target": {}}, delegate(None), delegate(""), agent(None), agent(" ")]:
                self.assert_allowed(call, env)

    def test_hook_exit_status_and_fail_open(self):
        blocked = json.dumps({"tool_name": "Agent", "tool_input": agent("haiku")})
        for payload, env, status in [
            (blocked, {}, 2),
            (json.dumps({"tool_input": delegate("gemini-4-neon")}), {}, 2),
            (json.dumps({"tool_input": {"target": '{"model": "gemini-4-neon"}'}}), {}, 2),
            (json.dumps({"tool_input": {"target": '{"model": "gpt-6.2-sol"}'}}), {}, 0),
            (blocked, {guard.UNRESTRICTED: "1"}, 0),
            (json.dumps({"tool_input": agent("opus")}), {}, 0),
            (json.dumps({"tool_name": "Bash", "tool_input": {"command": "echo haiku"}}), {}, 0),
            (json.dumps({"tool_name": "Bash", "tool_input": agent("haiku")}), {}, 0),
            (json.dumps({"tool_name": "mcp__x__ask", "tool_input": agent("haiku")}), {}, 0),
            (json.dumps({"tool_name": "delegate_task", "tool_input": delegate("haiku")}), {}, 2),
            (json.dumps({"tool_name": "mcp__t3-code__delegate_task",
                         "tool_input": delegate("haiku")}), {}, 2),
            (json.dumps({"tool_input": {"model": 5, "target": "neon"}}), {}, 0),
            (json.dumps({"tool_input": None}), {}, 0),
            ("[]", {}, 0),
            ("{}", {}, 0),
            ("", {}, 0),
            ("not JSON", {}, 0),
        ]:
            result = subprocess.run([sys.executable, spec.origin], input=payload, env=env,
                                    text=True, capture_output=True)
            self.assertEqual(result.returncode, status, payload)
            self.assertEqual(result.stderr.startswith("Blocked: "), status == 2, payload)

    def test_settings_run_the_hook_for_delegation_tools(self):
        settings = json.loads(
            pathlib.Path(__file__).parents[1].joinpath("settings.json").read_text())
        matchers = [entry["matcher"] for entry in settings["hooks"]["PreToolUse"]
                    if any("guard-delegate-model.py" in hook["command"] for hook in entry["hooks"])]
        self.assertEqual(matchers, ["mcp__t3-code__delegate_task|delegate_task|Agent"])
        self.assertEqual(matchers, ["|".join(guard.TOOLS)])


if __name__ == "__main__":
    unittest.main()
