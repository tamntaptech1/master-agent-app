"""Pure functions of the skill, run on the cases a test sends as JSON on stdin; the answers go to stdout as JSON."""
import datetime
import json
import os
import sys

skill = sys.argv[1]
sys.path.insert(0, skill)
sys.dont_write_bytecode = True
import bridge_common as common  # noqa: E402
import focus  # noqa: E402
import items  # noqa: E402
import posixpath  # noqa: E402

cases = json.load(sys.stdin)
out = {}


def attempt(fn):
    try:
        return {"ok": fn()}
    except Exception as e:  # the Rust side compares ok values and whether it failed
        return {"err": type(e).__name__}


out["claim_path"] = [attempt(lambda: focus.claim_path(raw, repo)) for raw, repo in cases["claim_path"]]
out["overlaps"] = [focus.overlaps(a, b) for a, b in cases["overlaps"]]
out["parse_due"] = [attempt(lambda: items.parse_due(t)) for t in cases["parse_due"]]
out["normpath"] = [posixpath.normpath(p) for p in cases["normpath"]]
out["casefold"] = [s.casefold() for s in cases["casefold"]]
out["splitlines"] = [s.splitlines() for s in cases["splitlines"]]
out["squash"] = [" ".join(s.split()) for s in cases["squash"]]
out["strip"] = [s.strip() for s in cases["strip"]]
out["dumps"] = [json.dumps(json.loads(t), ensure_ascii=False) for t in cases["json"]]
out["indent1"] = [json.dumps(json.loads(t), ensure_ascii=False, indent=1) for t in cases["json"]]


def iso(stamp):
    try:
        return datetime.datetime.fromisoformat(stamp).timestamp() if datetime.datetime.fromisoformat(stamp).tzinfo else None
    except ValueError:
        return None


out["parse_iso"] = [iso(s) for s in cases["parse_iso"]]
out["shlex"] = [__import__("shlex").split(s) for s in cases["shlex"]]
print(json.dumps(out))
