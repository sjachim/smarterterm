#!/usr/bin/env python3
"""A stand-in for Ollama's chat API, for tools/gui-smoke.sh: no model, no GPU.

usage: fake-ollama.py PORT LOG DIR

Asked with the agent helper's tools on offer, it answers with a call of
`run_command_in_current_shell` (the command `echo local-$((6*7))`); after the tool's result it
answers "Done.".

Asked to "say hello", it says hello, and how many answers it gave before in the conversation.

Asked to "look around", it uses stlocal's own tools instead: it reads DIR/marker.txt, then asks to
run `echo ran > DIR/ran.txt` for its output (which the user must allow), then answers with what the
command printed, or "Not allowed." if it was refused.

Each request is logged to LOG as one line: the tool names offered, the role of the last message
and the results of the tools called in this turn.

Asked for its models (GET /api/tags, as the settings window does through `stlocal
--list-models`), it has two: smoke-model and other-model; that request is logged as {"get": PATH}.
"""
import json
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

PORT, LOG, DIR = int(sys.argv[1]), sys.argv[2], sys.argv[3]


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        with open(LOG, "a") as log:
            log.write(json.dumps({"get": self.path}) + "\n")
        data = json.dumps({"models": [{"name": "smoke-model"}, {"name": "other-model"}]}).encode()
        self.send_response(200 if self.path == "/api/tags" else 404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        tools = [t.get("function", {}).get("name", "") for t in body.get("tools", [])]
        messages = body.get("messages") or [{}]
        last = messages[-1].get("role", "")
        users = [n for n, m in enumerate(messages) if m.get("role") == "user"]
        turn = messages[users[-1]:] if users else messages
        results = [m.get("content", "") for m in turn if m.get("role") == "tool"]
        with open(LOG, "a") as log:
            log.write(json.dumps({"tools": tools, "last": last, "results": results}) + "\n")
        def call(name, **arguments):
            return [{"message": {"role": "assistant", "content": "", "tool_calls": [
                        {"function": {"name": name, "arguments": arguments}}]}, "done": True}]
        if "say hello" in turn[0].get("content", ""):
            earlier = [m.get("content", "") for m in messages if m.get("role") == "assistant"]
            said = f"Hello again; {len(earlier)} answers before." if earlier else "Hello from the stand-in."
            lines = [{"message": {"role": "assistant", "content": said}, "done": True}]
        elif "look around" in turn[0].get("content", "") and "read_file" in tools:
            if not results:
                lines = call("read_file", path=f"{DIR}/marker.txt")
            elif len(results) == 1:
                lines = call("run_command_for_output", command=f"echo ran > {DIR}/ran.txt; echo ran-it",
                             reason="to try a command")
            else:
                said = "Not allowed." if "did not allow" in results[-1] else f"It printed {results[-1].strip()}."
                lines = [{"message": {"role": "assistant", "content": said}, "done": True}]
        elif last == "tool":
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
