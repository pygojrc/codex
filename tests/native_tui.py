"""End-to-end Dot login, room and native UI check with synthetic local data."""

import base64
import json
import os
import pty
import re
import select
import subprocess
import sys
import termios
import threading
import time
import uuid
from datetime import UTC, datetime
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.parse import unquote, urlsplit

room = uuid.uuid4().hex
name = "dot:demo.team"
profile = {
    "id": name,
    "display_name": "FixtureDot",
    "messaging_room_id": room,
    "is_primary": True,
}
user = "fixture-user"
claims = {
    "https://api.openai.com/auth": {
        "chatgpt_account_id": "account",
        "chatgpt_user_id": user,
        "chatgpt_account_user_id": "viewer",
        "chatgpt_plan_type": "plus",
    },
    "exp": 4102444800,
    "email": "test@example.invalid",
    "sub": user,
}
fake = (
    "e30."
    + base64.urlsafe_b64encode(json.dumps(claims).encode()).decode().rstrip("=")
    + ".fixture"
)
base = "/messaging/rooms/" + room
seen = []
sent = []


def message(text, author="dot-member", request_id=None):
    return {
        "id": uuid.uuid4().hex,
        "created_at": "2026-01-01T00:00:00Z",
        "role": "user",
        "account_user_id": author,
        "content": {"text": text},
        "request_id": request_id,
    }


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def handle_api(self):
        path = unquote(urlsplit(self.path).path)
        body = self.rfile.read(int(self.headers.get("Content-length", "0")))
        seen.append((self.command, path))
        status = 200
        if path.endswith("/accounts/check"):
            val = {
                "accounts": [
                    {
                        "id": "account",
                        "structure": "workspace",
                        "workspace_backend_origin": "https://chatgpt.com",
                        "account_routing_override": "NO_CONSTRAINT",
                    }
                ]
            }
        elif path == "/tbo/primary":
            val = {"profile": profile}
        elif path == "/tbo":
            val = {"items": [profile], "cursor": None}
        elif path == "/tbo/" + name:
            val = profile
        elif path == base:
            val = {
                "id": room,
                "aeon_id": name,
                "membership_status": "active",
                "read_receipts": [],
                "members": [
                    {"account_user_id": "viewer"},
                    {"aeon_id": name, "account_user_id": "dot-member"},
                ],
            }
        elif path == base + "/messages" and self.command == "GET":
            val = {"items": [message("FixtureHistory")] + sent, "prev_cursor": None}
        elif path == base + "/messages" and self.command == "POST":
            posted = json.loads(body)
            val = message(posted["content"]["text"], "viewer", posted["request_id"])
            sent.append(val)
        elif path in (base + "/read", base + "/responding_heartbeat"):
            val = {}
        else:
            status = 404
            val = {"error": "local fixture"}
        data = json.dumps(val).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    do_POST = do_GET = handle_api


def run(exe, override=False):
    seen.clear()
    sent.clear()
    with (
        TemporaryDirectory() as tmp,
        ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as backend,
    ):
        threading.Thread(target=backend.serve_forever, daemon=True).start()
        home = Path(tmp)
        url = f"http://127.0.0.1:{backend.server_port}"
        (home / "config.toml").write_text(
            f'chatgpt_base_url = "{url}"\ncli_auth_credentials_store = "file"\n[analytics]\nenabled=false\n'
        )
        env = {
            "HOME": tmp,
            "CODEX_HOME": tmp,
            "TERM": "xterm-256color",
            "SHELL": "/bin/bash",
            "PATH": "/usr/bin:/bin",
            "LANG": "C.UTF-8",
            "NO_PROXY": "127.0.0.1,localhost",
            "HTTPS_PROXY": "http://127.0.0.1:1",
            "HTTP_PROXY": "http://127.0.0.1:1",
        }
        args = [exe]
        if override:
            env["DOT_ACCESS_TOKEN"] = fake
            args += ["--id", name]
        else:
            auth = {
                "auth_mode": "chatgpt",
                "tokens": {
                    "id_token": fake,
                    "access_token": fake,
                    "account_id": "account",
                    "refresh_token": "test-only",
                },
                "last_refresh": datetime.now(UTC).isoformat(),
            }
            (home / "auth.json").write_text(json.dumps(auth))
        master, slave = pty.openpty()
        termios.tcsetwinsize(slave, (38, 125))
        proc = subprocess.Popen(
            args,
            env=env,
            cwd=tmp,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            start_new_session=True,
        )
        os.close(slave)
        out = b""

        def wait_for(predicate, seconds=35):
            nonlocal out
            start = time.monotonic()
            while proc.poll() is None and time.monotonic() - start < seconds:
                if select.select([master], [], [], 0.15)[0]:
                    try:
                        chunk = os.read(master, 65536)
                    except OSError:
                        break
                    out += chunk
                    if b"\x1b[6n" in chunk:
                        os.write(master, b"\x1b[1;1R")
                    if b"\x1b[?u" in chunk:
                        os.write(master, b"\x1b[?0u\x1b[?1;2c")
                if predicate():
                    return True
            return False

        try:
            assert wait_for(
                lambda: (
                    b"FixtureHistory" in re.sub(rb"\x1b\[[0-9;?]*[A-Za-z]", b"", out)
                )
            ), "history"
            assert ("GET", "/tbo/" + (name if override else "primary")) in seen
            time.sleep(0.45)
            os.write(master, b"DotFixtureSend")
            time.sleep(0.4)
            os.write(master, b"\r")
            assert wait_for(lambda: len(sent) > 0, 8), "send"
            assert [m["content"]["text"] for m in sent] == ["DotFixtureSend"]
            os.write(master, b"\x11")
            assert proc.wait(timeout=10) == 0
            if override:
                assert not (home / "auth.json").exists()
            print(
                "PASS native TUI",
                "override and --id" if override else "file login and primary",
                "history and explicit send",
            )
        except Exception:
            print("exit", proc.poll(), "routes", seen[:20])
            print(
                re.sub(rb"\x1b\[[0-9;?]*[A-Za-z]", b"", out).decode(errors="replace")[
                    -900:
                ]
            )
            raise
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
            os.close(master)
            backend.shutdown()


if __name__ == "__main__":
    for override in [False, True]:
        run(os.path.abspath(sys.argv[1]), override)
