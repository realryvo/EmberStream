import http.client
import json
import tempfile
import threading
import unittest
from server import ClipServer

TOKEN = "A" * 40
DATA = b"\x00\x00\x00\x18ftypisom" + b"\0" * 128

class ServerTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.server = ClipServer(("127.0.0.1", 0), self.tmp.name, TOKEN, quota=4096, max_upload=1024)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def tearDown(self):
        self.server.shutdown()
        self.server.server_close()
        self.tmp.cleanup()

    def request(self, method, path, data=None, headers=None):
        c = http.client.HTTPConnection("127.0.0.1", self.server.server_port, timeout=5)
        c.request(method, path, data, headers or {})
        r = c.getresponse()
        result = (r.status, dict(r.getheaders()), r.read())
        c.close()
        return result

    def upload(self):
        s, _, body = self.request("POST", "/api/clips", DATA, {"Authorization": "Bearer "+TOKEN, "Content-Type":"video/mp4"})
        self.assertEqual(s, 201)
        return json.loads(body)["id"]

    def test_upload_requires_auth_and_mp4(self):
        self.assertEqual(self.request("POST", "/api/clips", DATA, {"Content-Type":"video/mp4"})[0], 401)
        self.assertEqual(self.request("POST", "/api/clips", b"bad file not mp4", {"Authorization":"Bearer "+TOKEN, "Content-Type":"video/mp4"})[0], 415)
        self.assertEqual(self.request("POST", "/api/clips", b"x"*1025, {"Authorization":"Bearer "+TOKEN, "Content-Type":"video/mp4"})[0], 413)

    def test_public_stream_range_head_and_revoke(self):
        id_ = self.upload()
        url = "/v/"+id_+".mp4"
        s,h,b = self.request("GET", url)
        self.assertEqual((s,h["Content-Type"],b), (200,"video/mp4",DATA))
        self.assertEqual(self.request("HEAD", url)[1]["Content-Length"], str(len(DATA)))
        s,h,b = self.request("GET", url, headers={"Range":"bytes=4-7"})
        self.assertEqual((s,h["Content-Range"],b),(206,f"bytes 4-7/{len(DATA)}",b"ftyp"))
        self.assertEqual(self.request("GET", url, headers={"Range":"bytes=-5"})[2],DATA[-5:])
        self.assertEqual(self.request("GET", url,headers={"Range":"bytes=9000-9999"})[0],416)
        self.assertEqual(self.request("DELETE", "/api/clips/"+id_)[0],401)
        self.assertEqual(self.request("DELETE", "/api/clips/"+id_,headers={"Authorization":"Bearer "+TOKEN})[0],204)
        self.assertEqual(self.request("GET", url)[0],404)

    def test_no_listing_or_path_traversal(self):
        self.assertEqual(self.request("GET","/")[0],404)
        self.assertEqual(self.request("GET","/v/../server.py")[0],404)
        self.assertEqual(self.request("GET","/v/%2e%2e%2fserver.py")[0],404)

    def test_quota(self):
        self.server.quota = len(DATA)
        self.upload()
        self.assertEqual(self.request("POST","/api/clips",DATA,{"Authorization":"Bearer "+TOKEN,"Content-Type":"video/mp4"})[0],507)

if __name__ == "__main__":
    unittest.main()
