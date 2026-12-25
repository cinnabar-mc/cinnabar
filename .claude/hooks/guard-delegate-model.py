#!/usr/bin/env python3
"""Best-effort guard against delegating work to models the owner has not approved."""
import json
import os
import sys

TOOLS = ("mcp__t3-code__delegate_task", "delegate_task", "Agent")
UNRESTRICTED = "CINNABAR_ALLOW_UNRESTRICTED_DELEGATE_MODELS"
ALLOWLIST = "CINNABAR_ALLOWED_DELEGATE_MODELS"
ALLOW_NEON = "CINNABAR_ALLOW_NEON"
ALLOW_ASTRA_REVIEW = "CINNABAR_ALLOW_ASTRA_REVIEW"


def requested_model(tool_input):
    """Returns the model named by a delegate_task or Agent call, or "" when it is inherited."""
    target = tool_input.get("target")
    if isinstance(target, str):
        target = json.loads(target)  # T3 also accepts a JSON-encoded target.
    model = target.get("model") if isinstance(target, dict) else None
    model = model or tool_input.get("model")
    return model.strip() if isinstance(model, str) else ""


def denial(tool_input, env):
    """Returns why the policy in env rejects this call, or None when it is allowed."""
    model = requested_model(tool_input)
    if not model or env.get(UNRESTRICTED) == "1":
        return None
    name = model.lower()

    # An allowlist replaces the default rules; a blank one allows no named model.
    if ALLOWLIST in env:
        allowed = [entry.strip() for entry in env[ALLOWLIST].split(",") if entry.strip()]
        if any(entry.lower() in name for entry in allowed):
            return None
        return f"model '{model}' is not in {ALLOWLIST} ({', '.join(allowed) or 'empty'})."

    if any(family in name for family in ("fable", "haiku")):
        return f"model '{model}' is from a banned family (fable, haiku)."
    if any(family in name for family in ("neon", "gemini")) and env.get(ALLOW_NEON) != "1":
        return f"model '{model}' needs the owner's opt-in ({ALLOW_NEON}=1)."
    role = tool_input.get("role")
    review = isinstance(role, str) and role.strip().lower() == "review"
    if review and "astra" in name and env.get(ALLOW_ASTRA_REVIEW) != "1":
        return f"model '{model}' may not run reviews without the owner's opt-in ({ALLOW_ASTRA_REVIEW}=1)."
    return None


if __name__ == "__main__":
    try:
        event = json.load(sys.stdin)
        if event.get("tool_name", "Agent") not in TOOLS:
            sys.exit(0)
        reason = denial(event.get("tool_input", {}), os.environ)
    except Exception:
        sys.exit(0)  # fail open on malformed input
    if reason:
        print(f"Blocked: {reason} Pick an approved model or omit it to inherit yours.",
              file=sys.stderr)
        sys.exit(2)
