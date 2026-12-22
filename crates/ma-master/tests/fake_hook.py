#!/usr/bin/env python3
"""Stands in for `master-agent hook <event>`: claude runs it with the event as argument and the payload on stdin; it tells the daemon
(the Hook op: no token, the pane id from the environment the pane was given)."""
import json
import os
import socket
import sys

if sys.argv[1] == "wait-events":  # the background hook: ask until there is a message (or the window says leave), print it, exit 2
    import time
    sys.stdin.read()
    claude, first = os.getppid(), True
    while os.getppid() == claude:
        try:
            s = socket.socket(socket.AF_UNIX)
            s.settimeout(10)
            s.connect(os.environ["MASTER_AGENT_SOCK"])
            ask = {"pid": os.getpid(), "claude": claude, "first": first}
            s.sendall((json.dumps({"id": 1, "op": "hook", "pane": int(os.environ["MASTER_AGENT_PANE"]), "event": "WaitEvents", "payload": ask}) + "\n").encode())
            got = json.loads(s.makefile().readline())
        except (OSError, ValueError):
            break
        first = False
        if got.get("reply"):
            sys.stderr.write(got["reply"].get("stderr") or "")
            sys.exit(got["reply"]["exit"])
        time.sleep(0.05)
    sys.exit(0)

payload = sys.stdin.read()
try:
    payload = json.loads(payload) if payload.strip() else {}
except ValueError:
    payload = {}
s = socket.socket(socket.AF_UNIX)
s.settimeout(10)
s.connect(os.environ["MASTER_AGENT_SOCK"])
s.sendall((json.dumps({"id": 1, "op": "hook", "pane": int(os.environ["MASTER_AGENT_PANE"]), "event": sys.argv[2], "payload": payload}) + "\n").encode())
s.makefile().readline()
