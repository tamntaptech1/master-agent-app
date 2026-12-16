#!/usr/bin/env python3
"""Stands in for `master-agent hook <event>`: claude runs it with the event as argument and the payload on stdin; it tells the daemon
(the Hook op: no token, the pane id from the environment the pane was given)."""
import json
import os
import socket
import sys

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
