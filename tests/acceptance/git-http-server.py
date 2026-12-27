#!/usr/bin/env python3
"""Minimal smart-HTTP Git server for acceptance fixture repositories.

Serves bare repositories under --root on a loopback address using
git-http-backend. It is for disposable test environments only.
"""

import argparse
import http.server
import os
import shutil
import subprocess
import sys


def find_git_http_backend() -> str:
    try:
        exec_path = subprocess.check_output(
            ["git", "--exec-path"], text=True, stderr=subprocess.DEVNULL
        ).strip()
        candidate = os.path.join(exec_path, "git-http-backend")
        if os.path.isfile(candidate):
            return candidate
    except Exception:
        pass
    for candidate in (
        shutil.which("git-http-backend"),
        "/usr/lib/git-core/git-http-backend",
        "/usr/libexec/git-core/git-http-backend",
    ):
        if candidate and os.path.isfile(candidate):
            return candidate
    raise SystemExit("git-http-backend was not found")


class GitHandler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    root = ""
    backend = ""

    def handle_git(self) -> None:
        path, _, query = self.path.partition("?")
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length) if length > 0 else b""
        env = os.environ.copy()
        env.update(
            {
                "GIT_PROJECT_ROOT": self.root,
                "GIT_HTTP_EXPORT_ALL": "1",
                "PATH_INFO": path,
                "QUERY_STRING": query,
                "REQUEST_METHOD": self.command,
                "REMOTE_ADDR": self.client_address[0],
                "CONTENT_TYPE": self.headers.get("Content-Type", ""),
                "CONTENT_LENGTH": str(length),
            }
        )
        proc = subprocess.run(
            [self.backend],
            input=body,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        out = proc.stdout
        if b"\r\n\r\n" in out:
            head, _, payload = out.partition(b"\r\n\r\n")
        else:
            head, _, payload = out.partition(b"\n\n")
        status = 200
        headers = []
        for line in head.decode("latin1").splitlines():
            if ":" not in line:
                continue
            key, value = line.split(":", 1)
            if key.strip().lower() == "status":
                try:
                    status = int(value.strip().split()[0])
                except ValueError:
                    status = 200
            else:
                headers.append((key.strip(), value.strip()))
        self.send_response(status)
        for key, value in headers:
            self.send_header(key, value)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(payload)

    def do_GET(self) -> None:
        self.handle_git()

    def do_POST(self) -> None:
        self.handle_git()

    def do_HEAD(self) -> None:
        self.handle_git()

    def log_message(self, *args) -> None:
        pass


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", required=True)
    parser.add_argument("--port", type=int, default=9418)
    parser.add_argument("--bind", default="127.0.0.1")
    args = parser.parse_args()
    GitHandler.root = os.path.abspath(args.root)
    GitHandler.backend = find_git_http_backend()
    server = http.server.ThreadingHTTPServer((args.bind, args.port), GitHandler)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    sys.exit(main())
