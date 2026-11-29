#!/usr/bin/env python3
"""Minimal ACP v1 agent over stdio for spike B: initialize, session/new, session/prompt, and
session/load, which replays one line naming the session (for the smoke test's resume check)."""
import json, sys

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

n = 0
folders = {}  # session id -> the folder the session was started in
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        msg = json.loads(line)
    except ValueError:
        continue
    sys.stderr.write("mock<- %s\n" % line[:300]); sys.stderr.flush()
    mid, method, params = msg.get("id"), msg.get("method"), msg.get("params") or {}
    if method is None or mid is None:
        continue  # response or notification
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": True, "promptCapabilities": {"image": True}},
            "agentInfo": {"name": "mock-agent", "version": "0.0.1"},
            "authMethods": []}})
    elif method == "session/new":
        n += 1
        folders["mock-session-%d" % n] = params.get("cwd", "")
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": "mock-session-%d" % n}})
    elif method == "session/prompt":
        sid = params.get("sessionId")
        text = " ".join(b.get("text", "") for b in params.get("prompt", []) if b.get("type") == "text")
        reply = "MOCK-REPLY: hello from a **Linux** mock agent. Prompt had %d characters." % len(text)
        reply += "\n\nsession folder: %s" % folders.get(sid, "?")
        reply += "\n\nprompt began: %s" % " ".join(text.split())[:40]
        images = [b for b in params.get("prompt", []) if b.get("type") == "image"]
        if images:
            reply += "\n\nimages: %d (%s, base64 of %d characters)" % (len(images), images[0].get("mimeType"), len(images[0].get("data", "")))
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {
            "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": reply}}}})
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
    elif method == "session/load":
        sid = params.get("sessionId")
        folders[sid] = params.get("cwd", "")
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {
            "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "MOCK-HISTORY of %s" % sid}}}})
        send({"jsonrpc": "2.0", "id": mid, "result": {}})
    else:
        send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32601, "message": "Method not found: %s" % method}})
