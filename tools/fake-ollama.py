#!/usr/bin/env python3
"""A stand-in for Ollama's chat API, for tools/gui-smoke.sh: no model, no GPU.

usage: fake-ollama.py PORT LOG

Asked with the agent helper's tools on offer, it answers with a call of
`run_command_in_current_shell` (the command `echo local-$((6*7))`); after the tool's result it
answers "Done.". Each request is logged to LOG as one line: the tool names offered and the role
of the last message.
"""
import json
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

PORT, LOG = int(sys.argv[1]), sys.argv[2]


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        tools = [t.get("function", {}).get("name", "") for t in body.get("tools", [])]
        last = (body.get("messages") or [{}])[-1].get("role", "")
        with open(LOG, "a") as log:
            log.write(json.dumps({"tools": tools, "last": last}) + "\n")
        if last == "tool":
            lines = [{"message": {"role": "assistant", "content": "Done."}, "done": True}]
        elif "run_command_in_current_shell" in tools:
            call = {"function": {"name": "run_command_in_current_shell", "arguments": {
                "summary": "Print a number", "reason": "The smoke test asks for it",
                "command": "echo local-$((6*7))"}}}
            lines = [{"message": {"role": "assistant", "content": "", "tool_calls": [call]}, "done": False},
                     {"message": {"role": "assistant", "content": ""}, "done": True,
                      "prompt_eval_count": 10, "eval_count": 5}]
        else:
            lines = [{"message": {"role": "assistant", "content": "No tools were offered."}, "done": True}]
        data = "".join(json.dumps(line) + "\n" for line in lines).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/x-ndjson")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *args):
        pass


HTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
