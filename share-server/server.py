"""EmberStream unlisted clip server. Python 3.10+, standard library only.
Run behind a trusted HTTPS reverse proxy. No public upload/list endpoints.
"""
import hashlib
import hmac
import json
import os
import re
import secrets
import shutil
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit

ID = re.compile(r"^[0-9a-f]{32}$")
MAX_UPLOAD = 150 * 1024 * 1024


class ClipServer(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, address, data_dir, token, quota=20 * 1024**3, max_upload=MAX_UPLOAD):
        super().__init__(address, Handler)
        self.data = Path(data_dir).resolve()
        self.data.mkdir(parents=True, exist_ok=True)
        self.token = token.encode()
        self.quota = quota
        self.max_upload = max_upload
        self.lock = threading.Lock()
        self.reserved = 0
        # Reclaim incomplete uploads from a previous process.
        for path in self.data.glob("*.part"):
            if path.is_file():
                path.unlink(missing_ok=True)


class Handler(BaseHTTPRequestHandler):
    server_version = "EmberStreamClips/1"
    protocol_version = "HTTP/1.1"

    def setup(self):
        super().setup()
        self.connection.settimeout(60)

    # Don't expose unlisted IDs in default request logs.
    def log_message(self, fmt, *args):
        pass

    def _reply(self, status, body=b"", content_type="application/json", headers=None):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Connection", "close")
        for name, value in (headers or {}).items():
            self.send_header(name, value)
        self.end_headers()
        self.close_connection = True
        if self.command != "HEAD" and body:
            self.wfile.write(body)

    def _json(self, status, message):
        self._reply(status, json.dumps(message, separators=(",", ":")).encode())

    def _authorized(self):
        provided = self.headers.get("Authorization", "").encode()
        # Constant-time comparison; never log or expose the token.
        return hmac.compare_digest(provided, b"Bearer " + self.server.token)

    def do_POST(self):
        if urlsplit(self.path).path != "/api/clips":
            return self._json(404, {"error": "not found"})
        if not self._authorized():
            return self._json(401, {"error": "unauthorized"})
        if self.headers.get("Transfer-Encoding"):
            return self._json(400, {"error": "Content-Length required; chunked uploads not supported"})
        if self.headers.get("Content-Type", "").split(";")[0].lower() != "video/mp4":
            return self._json(415, {"error": "expected video/mp4"})
        try:
            size = int(self.headers.get("Content-Length", "0"))
        except ValueError:
            return self._json(400, {"error": "invalid length"})
        if not 12 <= size <= self.server.max_upload:
            return self._json(413, {"error": "file exceeds upload limit"})
        srv = self.server
        with srv.lock:
            used = sum(p.stat().st_size for p in srv.data.glob("*.mp4") if p.is_file())
            if used + srv.reserved + size > srv.quota or shutil.disk_usage(srv.data).free < size + 64 * 1024**2:
                return self._json(507, {"error": "storage quota reached"})
            srv.reserved += size
        clip_id = secrets.token_hex(16)
        temp = srv.data / (clip_id + ".part")
        target = srv.data / (clip_id + ".mp4")
        try:
            prefix = self.rfile.read(12)
            # MP4 ISO BMFF file type box. The desktop client additionally transcodes to H264/AAC.
            if len(prefix) != 12 or prefix[4:8] != b"ftyp" or int.from_bytes(prefix[:4], "big") < 12:
                return self._json(415, {"error": "not an MP4 file"})
            with temp.open("xb") as output:
                output.write(prefix)
                remaining = size - len(prefix)
                while remaining:
                    data = self.rfile.read(min(1024 * 1024, remaining))
                    if not data:
                        raise OSError("incomplete upload")
                    output.write(data)
                    remaining -= len(data)
                output.flush()
                os.fsync(output.fileno())
            with srv.lock:
                temp.replace(target)
            self._json(201, {"id": clip_id})
        except (OSError, TimeoutError):
            try:
                self._json(400, {"error": "upload interrupted"})
            except OSError:
                pass
        finally:
            temp.unlink(missing_ok=True)
            with srv.lock:
                srv.reserved -= size

    def do_DELETE(self):
        match = re.fullmatch(r"/api/clips/([0-9a-f]{32})", urlsplit(self.path).path)
        if not match:
            return self._json(404, {"error": "not found"})
        if not self._authorized():
            return self._json(401, {"error": "unauthorized"})
        with self.server.lock:
            (self.server.data / (match[1] + ".mp4")).unlink(missing_ok=True)
        self._reply(204)

    def do_HEAD(self):
        self._video()

    def do_GET(self):
        self._video()

    def _video(self):
        route = urlsplit(self.path).path
        if route == "/health":
            return self._json(200, {"status": "ok"})
        match = re.fullmatch(r"/v/([0-9a-f]{32})\.mp4", route)
        if not match:
            return self._json(404, {"error": "not found"})
        path = self.server.data / (match[1] + ".mp4")
        try:
            video = path.open("rb")
        except OSError:
            return self._json(404, {"error": "not found"})
        with video:
            size = os.fstat(video.fileno()).st_size
            start, end, status = 0, size - 1, 200
            header = self.headers.get("Range")
            if header:
                r = re.fullmatch(r"bytes=(\d*)-(\d*)", header.strip())
                try:
                    if not r or not (r[1] or r[2]):
                        raise ValueError
                    if not r[1]:
                        count = int(r[2])
                        if count <= 0:
                            raise ValueError
                        start = max(0, size - count)
                    else:
                        start = int(r[1])
                        end = min(size - 1, int(r[2])) if r[2] else size - 1
                    if not 0 <= start <= end < size:
                        raise ValueError
                except ValueError:
                    return self._reply(416, headers={"Content-Range": f"bytes */{size}", "Accept-Ranges": "bytes"})
                status = 206
            self.send_response(status)
            self.send_header("Content-Type", "video/mp4")
            self.send_header("Content-Disposition", 'inline; filename="EmberStream-clip.mp4"')
            self.send_header("Content-Length", str(end - start + 1))
            self.send_header("Accept-Ranges", "bytes")
            self.send_header("Cache-Control", "private, max-age=300")
            self.send_header("X-Content-Type-Options", "nosniff")
            self.send_header("Connection", "close")
            if status == 206:
                self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
            self.end_headers()
            self.close_connection = True
            if self.command == "HEAD":
                return
            video.seek(start)
            remaining = end - start + 1
            try:
                while remaining:
                    chunk = video.read(min(256 * 1024, remaining))
                    if not chunk:
                        break
                    self.wfile.write(chunk)
                    remaining -= len(chunk)
            except (BrokenPipeError, ConnectionResetError, TimeoutError):
                pass


def main():
    token = os.environ.get("EMBER_SHARE_TOKEN", "")
    if len(token) < 32 or any(c in token for c in "\r\n"):
        raise SystemExit("Set EMBER_SHARE_TOKEN to a strong random token (at least 32 characters).")
    folder = os.environ.get("EMBER_SHARE_DIR", "./clips")
    port = int(os.environ.get("EMBER_SHARE_PORT", "8787"))
    quota = int(os.environ.get("EMBER_SHARE_QUOTA_GIB", "20")) * 1024**3
    # Only bind loopback; reverse proxy supplies HTTPS.
    with ClipServer(("127.0.0.1", port), folder, token, quota) as server:
        print(f"EmberStream clip server listening on 127.0.0.1:{port}", flush=True)
        server.serve_forever()


if __name__ == "__main__":
    main()
