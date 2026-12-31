# EmberStream sharing server

Local capture is fully functional without this service. Deploy this only if you
want shareable links. The desktop app encodes selected videos as H.264/AAC MP4
with fast start, uploads over HTTPS after confirmation, and copies an unlisted
direct video link. Anyone with the link can access it. Discord may inline-play
direct HTTPS MP4 links; its current client, size limits and media proxy decide
whether they embed. Links also play in ordinary browsers. No Discord bot,
automatic background upload, or third-party storage is required.

## On your own Linux VPS

Install Python 3.10+ and Nginx, arrange DNS and a trusted TLS certificate for your
clip domain. The server has no third-party Python dependencies.

```bash
cd share-server
# Use this value in the desktop Sharing settings too. Treat it as a password.
export EMBER_SHARE_TOKEN="$(python3 -c 'import secrets; print(secrets.token_urlsafe(48))')"
export EMBER_SHARE_DIR="$HOME/emberstream-clips"
export EMBER_SHARE_QUOTA_GIB=20
python3 server.py
```

Copy the token locally into a protected environment file if running via systemd;
never commit it. Use one service process per storage directory, run as a dedicated
non-root user, and keep the storage folder private. Add HTTPS reverse proxy settings
to your own Nginx configuration (replace the example domain/certificate paths):

```nginx
server {
    listen 443 ssl;
    server_name clips.example.com;
    ssl_certificate /etc/letsencrypt/live/clips.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/clips.example.com/privkey.pem;
    client_max_body_size 150m;
    location / {
        proxy_pass http://127.0.0.1:8787;
        proxy_http_version 1.1;
        proxy_request_buffering off;
        proxy_read_timeout 120s;
        proxy_send_timeout 120s;
        access_log off; # unlisted clip IDs should not appear in proxy logs
    }
}
```

Keep the backend on loopback. Configure firewall/rate limits for internet traffic,
back up storage, and monitor disk space. The single bearer token grants upload
and revoke scope to the owner; don't distribute it to viewers. For a public multi-user
service, add accounts, per-user ownership, moderation and rate limiting before opening
registration. Upload limit is 150 MiB, total quota defaults to 20 GiB. Videos are
unlisted, not private/authenticated downloads. Revoking deletes the server file, not
local media or previously downloaded/cached copies.

In EmberStream: **Gaming > Sharing settings**, enter the HTTPS base URL (for example,
`https://clips.example.com`) and upload token, then Save connection. Choose Share on
a finished capture, confirm upload, then paste the copied direct MP4 link in Discord.
Choose Revoke on a shared video to remove the server copy.

Tests: `python3 -m unittest -v test_server.py` from this folder.
