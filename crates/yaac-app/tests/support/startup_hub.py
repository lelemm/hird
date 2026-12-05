"""Disposable attach fixture for startup measurements. No targets or real conversations."""

import argparse
import datetime
import json
import socketserver
import struct
import time
from pathlib import Path

STAMP = "2026-12-04T00:00:00Z"
TARGET = dict(id="fixture", name="Startup fixture", enabled=True,
              transport={"kind": "local"}, state={"status": "connected"})
PROJECTS = [dict(id=f"p{i}", name=f"Workspace {i + 1}", folder=f"/fixture/{i}",
                 createdAt=STAMP, discovery="disabled") for i in range(3)]


def summary(index, changed):
    project = PROJECTS[(index - 1) // 40 % len(PROJECTS)]
    updated = 1000 if changed and index == 42 else index
    return dict(id=f"t{index}", instance="fixture", title=f"Conversation {index:03d}",
                cwd=project["folder"], state="idle", control="free", originKind="yaac",
                project=dict(kind="user", id=project["id"], displayName=project["name"], path=project["folder"]),
                createdAt=STAMP, updatedAt=datetime.datetime.fromtimestamp(
                    1796342400 + updated, datetime.timezone.utc).isoformat())


class Attach(socketserver.StreamRequestHandler):
    def handle(self):
        changed = self.server.revision_file is not None and self.server.revision_file.exists()
        try:
            while prefix := self.rfile.read(4):
                size, = struct.unpack("<I", prefix)
                if not 1 < size <= 1 << 20:
                    return
                frame = self.rfile.read(size)
                if frame[0] != 1:
                    continue
                message = json.loads(frame[1:])
                if "id" not in message:
                    continue
                result = self.reply(message["method"], message.get("params") or {}, changed)
                reply = b"\x01" + json.dumps(dict(id=message["id"], result=result), separators=(",", ":")).encode()
                self.wfile.write(struct.pack("<I", len(reply)) + reply)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def reply(self, method, params, changed):
        if method == "hub/hello":
            time.sleep(.25)
            return dict(build=params["build"], hubId="startup-fixture", hostName="Startup fixture",
                        clientId="fixture-window", targets=[TARGET])
        if method == "hub/inbox/list":
            return dict(targets=[])
        if method == "hub/uiState/get":
            return dict(values={"grouping": {"machine": False, "project": True, "worktree": False}})
        if method == "hub/notifications/subscribe":
            return dict(revision=1, items=[])
        if method == "hub/request":
            return self.target_reply(params["method"], params.get("params") or {}, changed)
        return {}

    def target_reply(self, method, params, changed):
        if method == "thread/sync":
            time.sleep(.34)
            page = int(params.get("token") or "0")
            pages = (range(1, 5), range(41, 45),
                     [i for i in range(120, 0, -1) if not (1 <= i <= 4 or 41 <= i <= 44)])
            ids = pages[page] if page < len(pages) else []
            rows = [summary(i, changed) for i in ids if not (changed and i == 118)]
            if self.server.large_history and page == 2:
                archived = summary(122, changed)
                archived["archived"] = True
                rows.append(archived)
            if changed and page == 2:
                new = summary(1, False)
                new.update(id="t121", title="Conversation 121")
                rows.append(new)
            return dict(token=str(page + 1), full=page == 0, more=page < 2, changed=rows)
        if method == "provider/list":
            return dict(providers=[dict(instance="fixture", kind="codex", displayName="Fixture",
                                        backend="daemon", store={}, status="ready", revision=1)])
        if method == "project/list":
            return dict(projects=PROJECTS)
        if method in ("thread/subscribe", "thread/read") and self.server.request_log is not None:
            with self.server.request_log.open("a") as log:
                log.write(f"{method} {params['threadId']}\n")
        if method == "thread/subscribe":
            return dict(mode="reset", epoch=1, headSeq=2, control="free")
        if method == "thread/read":
            if self.server.large_history:
                thread = params["threadId"]
                items = [
                    dict(id=f"msg-{i}", turnId=f"turn-{i}", kind="agentMessage", status="completed",
                         text=f"{thread} saved message {i}: " + ("Synthetic conversation text. " * 13))
                    for i in range(120, 0, -1)
                ]
                return dict(position=dict(epoch=1, seq=120), items=items)
            time.sleep(.18)
            return dict(position=dict(epoch=1, seq=2), items=[
                dict(id="a1", turnId="turn-a", kind="agentMessage", status="completed",
                     text="This is the newest reply in the startup fixture."),
                dict(id="u1", turnId="turn-a", kind="userMessage", status="completed",
                     parts=[dict(type="text", text="Show the conversation tail.")]),
            ])
        return {}


class TcpServer(socketserver.ThreadingTCPServer):
    daemon_threads = True


class UnixServer(socketserver.ThreadingUnixStreamServer):
    daemon_threads = True


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--unix", type=Path)
    parser.add_argument("--revision-file", type=Path)
    parser.add_argument("--large-history", action="store_true")
    parser.add_argument("--request-log", type=Path)
    args = parser.parse_args()
    if args.unix is not None:
        server = UnixServer(str(args.unix), Attach)
        endpoint = str(args.unix)
    else:
        while True:
            server = TcpServer(("127.0.0.1", 0), Attach, bind_and_activate=False)
            server.server_bind()
            if server.server_address[1] != 47380:
                server.server_activate()
                break
            server.server_close()
        endpoint = f"127.0.0.1:{server.server_address[1]}"
    with server:
        server.revision_file = args.revision_file
        server.large_history = args.large_history
        server.request_log = args.request_log
        print(endpoint, flush=True)
        server.serve_forever()


if __name__ == "__main__":
    main()
