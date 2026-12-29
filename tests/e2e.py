"""Run the release binary against a local Dot fixture and a real MCP SDK."""
import asyncio
import base64
import json
import os
import pty
import re
import termios
import select
import time
from pathlib import Path
import subprocess
import threading
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit, unquote
from tempfile import TemporaryDirectory

import httpx2
from mcp import ClientSession
from mcp.client.streamable_http import streamable_http_client

room = str(uuid.uuid4())
root = "/messaging/rooms/" + room
dot = {"id": "dot:demo.team/alpha+==?x#1", "display_name": "Dot", "messaging_room_id": room}
timestamp = "2026-12-30T01:02:03Z"
png = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
messages = []
uploads = []
writes = []
active = True
primary = dot
entries = [dict(dot, is_primary=True)]
named_requests = []
shared = {"id": "team:shared/a?#", "display_name":"Shared", "scope":"shared"}
shared_room = str(uuid.uuid4())
dm_path = "/messaging/dots/"



def message(mid, who, text):
    return dict(id=mid, role="user", account_user_id=who, created_at=timestamp, content={"text": text})


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, data, code=200):
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(data if isinstance(data, bytes) else json.dumps(data).encode())

    def do_GET(self):
        assert "Authorization" not in self.headers
        u = urlsplit(self.path)
        q = parse_qs(u.query)
        if u.path == "/tbo/primary":
            return self.reply({"profile": primary})
        if u.path.startswith("/tbo/"):
            named_requests.append(self.path)
            assert len(u.path.split("/")) == 3 and not u.query and not u.fragment
            for item in [dot, shared]:
                if unquote(u.path[5:]) == item["id"]:
                    return self.reply(item)
            return self.reply({}, 404)
        if u.path == "/messaging/rooms/" + shared_room:
            return self.reply(dict(id=shared_room, aeon_id=shared["id"], membership_status="active",
                                   members=[dict(account_user_id="viewer"), dict(account_user_id="bot", aeon_id=shared["id"])]))
        if u.path == "/tbo":
            return self.reply({"items": entries, "cursor": None if "cursor" in q else "p2"})
        if u.path == root:
            return self.reply(dict(id=room, aeon_id=dot["id"], membership_status="active" if active else "removed",
                                   members=[dict(account_user_id="viewer"), dict(account_user_id="bot", aeon_id=dot["id"])]))
        if u.path == root + "/messages":
            assert q["limit"] == ["20"]
            if "before" in q:
                return self.reply({"items": [message("old", "bot", "earlier")]})
            if "reply_root_message_id" in q:
                return self.reply({"items": [message("child", "bot", "thread")]})
            page = messages
            if "after" in q:
                page = page[next(i for i, m in enumerate(page) if m["id"] == q["after"][0]) + 1:]
            return self.reply({"items": page, "prev_cursor": "older"})
        if u.path.startswith(root + "/files/"):
            fid = u.path.split("/")[-1]
            url = "/estuary/content?x=1" if fid == "f1" else "https://invalid.example/x"
            return self.reply(dict(id=fid, mime_type="image/png", name="image.png", download_url=url))
        if u.path == "/estuary/content":
            return self.reply(png)
        self.reply({}, 404)

    def do_POST(self):
        data = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        assert "Authorization" not in self.headers
        if self.path.startswith(dm_path):
            assert self.path.endswith("/dm") and self.path.count("/") == 4
            assert unquote(self.path[len(dm_path):-3]) == shared["id"]
            return self.reply({"id": shared_room})
        if self.path == root + "/files":
            assert 'name="file"' in data.decode("latin1")
            uploads.append(data)
            return self.reply({"id": "f" + str(len(uploads))})
        body = json.loads(data or b"{}")
        writes.append((self.command, self.path, body))
        if self.path == root + "/messages":
            assert body["idempotency_token"] == body["request_id"]
            mid = "m" + str(len(messages))
            sent = message(mid, "viewer", body["content"]["text"])
            sent.update(request_id=body["request_id"], content=body["content"])
            messages.extend([sent, message(mid+"r", "bot", "received")])
            if body["content"]["text"] == "lost":
                return self.reply({}, 503)
            return self.reply(sent)
        self.reply({})

    do_DELETE = do_POST


async def exercise(url):
    global active, primary, entries
    async with httpx2.AsyncClient(trust_env=False, timeout=10) as http:
        assert (await http.post(url, headers={"Origin": "https://invalid.example"}, json={})).status_code == 403
        assert (await http.post(url, headers={"Host": "invalid.example"}, json={})).status_code == 403
        assert (await http.post(url, json={"jsonrpc": "2.0", "method": "notifications/initialized"})).status_code == 202
        async with streamable_http_client(url, http_client=http) as streams:
            async with ClientSession(*streams) as client:
                init = await client.initialize()
                tools = {t.name for t in (await client.list_tools()).tools}
                calls = set()

                async def call(name, bad=False, **args):
                    calls.add(name)
                    res = await client.call_tool(name, args)
                    assert bool(res.is_error) == bad, (name, res)
                    return json.loads(res.content[0].text) if not bad else res.content[0].text

                assert len((await call("dot_list"))["items"]) == 1
                assert (await call("dot_info"))["id"] == dot["id"]
                assert (await call("dot_info", dot_id=dot["id"]))["id"] == dot["id"]
                assert (await call("dot_info", dot_id=shared["id"]))["room_id"] == shared_room
                primary = {"id": dot["id"]}
                assert (await call("dot_info"))["room_id"] == room
                primary = None
                assert (await call("dot_info"))["id"] == dot["id"]
                entries = [dict(dot, is_primary=False), shared]
                assert "/use" in await call("dot_info", bad=True)
                entries = [dict(dot, is_primary=True)]
                primary = dict(dot, messaging_room_id="bad:room")
                assert "messaging_room_id" in await call("dot_info", bad=True)
                primary = dot
                for bad_id in ["", ".", "..", "a\u0000b"]:
                    await call("dot_info", dot_id=bad_id, bad=True)
                print("PASS: opaque Dot ID, named/shared paths, catalog fallback, ambiguous selection, room errors")
                assert (await call("dot_history", before="older"))["items"][0]["id"] == "old"
                assert (await call("dot_history", reply_root_message_id="old"))["items"][0]["id"] == "child"
                await call("dot_history", bad=True, before="x", after="y")
                await call("dot_send", bad=True, files=[{"name": "../private"}])
                await call("dot_send", bad=True, files=[{"name": "link"}])
                await call("dot_send", bad=True, files=[{"name": "bad.png", "base64": "YWJj"}])
                assert not uploads and not writes
                result = await call("dot_send", text="hello", reply_to="reply:1/x+=", wait_seconds=3,
                                    files=[dict(name="photo.png", base64=base64.b64encode(png).decode()), dict(name="note.txt")])
                assert result["replies"][0]["content"]["text"] == "received"
                assert writes[-1][2]["reply_to"]["message_id"] == "reply:1/x+="
                assert [x["file_id"] for x in writes[-1][2]["content"]["attachments"]] == ["f1", "f2"]
                assert png in uploads[0] and b"hello file" in uploads[1]
                assert (await call("dot_wait", after="m0", wait_seconds=1))["items"][0]["id"] == "m0r"
                assert (await call("dot_send", text="lost"))["sent"]["id"] == "m2"
                assert len(writes) == 2
                assert (await call("dot_upload", file={"name": "note.txt"}))["file_id"] == "f3"
                await call("dot_send", file_ids=["f3"])
                assert writes[-1][2]["content"]["attachments"][0]["file_id"] == "f3"
                assert base64.b64decode((await call("dot_download", file_id="f1"))["base64"]) == png
                await call("dot_download", bad=True, file_id="f2")
                await call("dot_react", message_id="msg:reply/1?#", emoji="👍")
                assert unquote(writes[-1][1].split("/")[-2]) == "msg:reply/1?#"
                await call("dot_react", message_id="m0r")
                assert writes[-1][0] == "DELETE"
                await call("dot_read", last_read_at=timestamp)
                await call("dot_typing")
                active = False
                await call("dot_send", text="blocked", bad=True)
                assert writes[-1][1].endswith("/responding_heartbeat")
                assert calls == tools, (calls, tools)
                print("PASS: MCP", init.protocol_version, len(tools), "tools + loopback, origin, attachments, recovery, inactive room")



def terminal(exe, env, recover=False):
    global primary
    if recover:
        primary = dict(dot, messaging_room_id="bad:room")
    master, slave = pty.openpty()
    termios.tcsetwinsize(slave, (32, 115))
    proc = subprocess.Popen([exe], stdin=slave, stdout=slave, stderr=slave,
                            env=env | {"TERM": "xterm-256color"})
    os.close(slave)
    def expect(label):
        out = b""
        deadline = time.monotonic() + 7
        while time.monotonic() < deadline:
            if select.select([master], [], [], 0.2)[0]:
                out += os.read(master, 65536)
                if label.encode() in re.sub(rb"\x1b\[[\d;?]*[A-Za-z]", b"", out):
                    return
        raise AssertionError((label, out[-350:]))
    try:
        if recover:
            expect("messaging_room_id")
            os.write(master, b"draft-123\r")
            expect("草稿已保留")
            assert not writes
            primary = dot
            os.write(master, b"\x1b[15~")
            expect("已连接")
            assert not writes
            os.write(master, b"\r")
            expect("已发送")
            assert len(writes) == 1 and writes[0][2]["content"]["text"] == "draft-123"
            os.write(master, b"\x03")
            assert proc.wait(timeout=3) == 0
            print("PASS: TUI connection failure, preserved draft, F5 reconnect, explicit send")
            return
        expect("已连接")
        os.write(master, b"/dots\r")
        expect("dot:demo.team")
        os.write(master, b"/help\r")
        expect("/attach")
        os.write(master, b"/help\r")
        os.write(master, "测试终端\r".encode())
        expect("已发送")
        assert writes[-1][2]["content"]["text"] == "测试终端"
        assert not named_requests, "primary TUI send re-opened a named Dot"
        expect("received")
        os.write(master, b"\x03")
        assert proc.wait(timeout=3) == 0
        print("PASS: dot TUI startup, help, Chinese message, poll, exit")
    finally:
        if proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=3)
        os.close(master)



def check_help(exe, tmp):
    # No credentials, network access or listener should be needed for help.
    Path(tmp, "auth.json").write_text("{malformed")
    env = {"CODEX_HOME": tmp, "DOT_PORT": "invalid", "DOT_ACCESS_TOKEN": "invalid"}
    for prefix in [[], ["dot-server"]]:
        for flag in ["-h", "--help"]:
            doc = subprocess.check_output([exe, *prefix, flag], env=env, timeout=3, text=True)
            for term in ["~/.codex/auth.json", "CODEX_HOME", "DOT_ACCESS_TOKEN",
                         "http://127.0.0.1:8787/mcp", "tools/call", "tools/list",
                         "dot_list", "dot_info", "dot_history", "dot_send", "dot_wait",
                         "dot_upload", "dot_download", "dot_react", "dot_read", "dot_typing"]:
                assert term in doc, (prefix, flag, term)
            if not prefix:
                assert "/attach" in doc and "/reply" in doc and "/older" in doc
    Path(tmp, "auth.json").unlink()
    print("PASS: CLI help, MCP tools and login precedence documentation")


if __name__ == "__main__":
    with TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as backend:
        Path(tmp, "note.txt").write_text("hello file")
        Path(tmp, "link").symlink_to("/dev/null")
        threading.Thread(target=backend.serve_forever, daemon=True).start()
        env = dict(DOT_MOCK_PORT=str(backend.server_port), DOT_PORT="0", DOT_UPLOAD_DIR=tmp)
        exe = os.environ.get("DOT_BIN", "target/release/dot")
        check_help(exe, tmp)
        terminal(exe, env)
        writes.clear()
        messages.clear()
        terminal(exe, env, recover=True)
        writes.clear()
        messages.clear()
        proc = subprocess.Popen([exe, "dot-server"], env=env, stdout=subprocess.PIPE, text=True)
        try:
            url = proc.stdout.readline().strip()
            assert url.startswith("http://127.0.0.1:"), url
            asyncio.run(exercise(url))
        finally:
            proc.terminate()
            proc.wait(timeout=5)
            backend.shutdown()
