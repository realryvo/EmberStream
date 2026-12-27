//! Sign-in and stream setup for Twitch (device code flow) and YouTube (browser + PKCE).
//! Passwords are never seen by this app. Tokens are saved encrypted with Windows DPAPI.
use crate::config::{data_dir, Config, StreamMeta};
use crate::win;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TWITCH_SCOPES: &str = "channel:read:stream_key channel:manage:broadcast";
const GOOGLE_SCOPE: &str = "https://www.googleapis.com/auth/youtube";
const YT: &str = "https://www.googleapis.com/youtube/v3";

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Login {
    pub name: String,
    pub user_id: String,
    access: String,
    refresh: String,
    expires: u64,
}

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    twitch: Option<Login>,
    youtube: Option<Login>,
}

#[derive(Default)]
pub struct State {
    saved: Saved,
    /// Shown while waiting for the Twitch code to be approved.
    pub twitch_code: Option<(String, String)>,
    pub busy: [bool; 2],
    pub status: [String; 2],
    /// The running YouTube broadcast, so its title can be edited while live.
    pub broadcast: Option<(String, String)>,
    pub categories: Vec<(String, String)>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Platform {
    Twitch = 0,
    YouTube = 1,
}

#[derive(Clone)]
pub struct Accounts {
    pub state: Arc<Mutex<State>>,
    cancel: [Arc<AtomicBool>; 2],
    /// Twitch refresh tokens are single use, so only one refresh may run at a time.
    refreshing: Arc<Mutex<()>>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn http() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).build()
}

/// Turn a response into JSON, or a readable error from the service.
fn read(result: Result<ureq::Response, ureq::Error>) -> Result<Value, String> {
    match result {
        Ok(r) if r.status() == 204 => Ok(Value::Null),
        Ok(r) => r.into_json().map_err(|e| e.to_string()),
        Err(ureq::Error::Status(code, r)) => {
            let body: Value = r.into_json().unwrap_or_default();
            let message = body["error"]["message"]
                .as_str()
                .or_else(|| body["message"].as_str())
                .or_else(|| body["error_description"].as_str())
                .or_else(|| body["error"].as_str())
                .unwrap_or("request failed");
            Err(format!("{message} ({code})"))
        }
        Err(e) => Err(format!("network error: {}", e.kind())),
    }
}

fn text(v: &Value) -> Result<String, String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_owned).ok_or_else(|| "unexpected reply from the service".into())
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn random() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|e| e.to_string())?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// RFC 3339 UTC timestamp.
fn timestamp(secs: u64) -> String {
    let (days, rest) = ((secs / 86400) as i64, secs % 86400);
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rest / 3600, rest / 60 % 60, rest % 60)
}

impl Accounts {
    pub fn load() -> Self {
        let saved = std::fs::read(data_dir().join("accounts.dat"))
            .ok()
            .and_then(|b| win::unprotect(&b))
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self {
            state: Arc::new(Mutex::new(State { saved, ..Default::default() })),
            cancel: Default::default(),
            refreshing: Arc::default(),
        }
    }

    fn save(saved: &Saved) {
        if let Some(bytes) = serde_json::to_vec(saved).ok().and_then(|b| win::protect(&b)) {
            let _ = std::fs::write(data_dir().join("accounts.dat"), bytes);
        }
    }

    pub fn name(&self, p: Platform) -> Option<String> {
        let s = self.state.lock().unwrap();
        match p {
            Platform::Twitch => &s.saved.twitch,
            Platform::YouTube => &s.saved.youtube,
        }
        .as_ref()
        .map(|l| l.name.clone())
    }

    fn store(&self, p: Platform, login: Option<Login>) {
        let mut s = self.state.lock().unwrap();
        match p {
            Platform::Twitch => s.saved.twitch = login,
            Platform::YouTube => s.saved.youtube = login,
        }
        Self::save(&s.saved);
    }

    pub fn sign_out(&self, p: Platform) {
        self.store(p, None);
        self.state.lock().unwrap().status[p as usize].clear();
    }

    pub fn cancel(&self, p: Platform) {
        self.cancel[p as usize].store(true, Ordering::Relaxed);
    }

    pub fn sign_in(&self, p: Platform, c: &Config) {
        let i = p as usize;
        {
            let mut s = self.state.lock().unwrap();
            if s.busy[i] {
                return;
            }
            s.busy[i] = true;
            s.status[i] = "Opening your browser…".into();
        }
        self.cancel[i].store(false, Ordering::Relaxed);
        let me = self.clone();
        let (twitch, id, secret) = (
            c.twitch_client_id.trim().to_owned(),
            c.google_client_id.trim().to_owned(),
            c.google_client_secret.trim().to_owned(),
        );
        std::thread::spawn(move || {
            let result = match p {
                Platform::Twitch => me.twitch_flow(&twitch),
                Platform::YouTube => me.google_flow(&id, &secret),
            };
            let status = match result {
                Ok(login) => {
                    me.store(p, Some(login));
                    String::new()
                }
                Err(e) => e,
            };
            let mut s = me.state.lock().unwrap();
            s.busy[i] = false;
            s.status[i] = status;
            if p == Platform::Twitch {
                s.twitch_code = None;
            }
        });
    }

    fn cancelled(&self, p: Platform) -> bool {
        self.cancel[p as usize].load(Ordering::Relaxed)
    }

    fn twitch_flow(&self, client_id: &str) -> Result<Login, String> {
        if client_id.is_empty() {
            return Err("Add your Twitch Client ID first (see the guide).".into());
        }
        let d = read(http().post("https://id.twitch.tv/oauth2/device").send_form(&[("client_id", client_id), ("scopes", TWITCH_SCOPES)]))?;
        let (device, user, url) = (text(&d["device_code"])?, text(&d["user_code"])?, text(&d["verification_uri"])?);
        {
            let mut s = self.state.lock().unwrap();
            s.twitch_code = Some((user, url.clone()));
            s.status[0] = "Approve the code in your browser.".into();
        }
        win::open_url(&url);
        let mut wait = d["interval"].as_u64().unwrap_or(5).max(3);
        let deadline = Instant::now() + Duration::from_secs(d["expires_in"].as_u64().unwrap_or(1800));
        while Instant::now() < deadline {
            for _ in 0..wait * 10 {
                if self.cancelled(Platform::Twitch) {
                    return Err("Cancelled.".into());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let reply = read(http().post("https://id.twitch.tv/oauth2/token").send_form(&[
                ("client_id", client_id),
                ("scopes", TWITCH_SCOPES),
                ("device_code", &device),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ]));
            match reply {
                Ok(t) => {
                    let access = text(&t["access_token"])?;
                    let users = read(
                        http()
                            .get("https://api.twitch.tv/helix/users")
                            .set("Client-Id", client_id)
                            .set("Authorization", &format!("Bearer {access}"))
                            .call(),
                    )?;
                    return Ok(Login {
                        name: text(&users["data"][0]["display_name"])?,
                        user_id: text(&users["data"][0]["id"])?,
                        access,
                        refresh: text(&t["refresh_token"])?,
                        expires: now() + t["expires_in"].as_u64().unwrap_or(3600),
                    });
                }
                Err(e) if e.contains("authorization_pending") => {}
                Err(e) if e.contains("slow_down") => wait += 5,
                Err(e) => return Err(e),
            }
        }
        Err("The code expired. Try again.".into())
    }

    fn google_flow(&self, id: &str, secret: &str) -> Result<Login, String> {
        if id.is_empty() || secret.is_empty() {
            return Err("Add your Google Client ID and secret first (see the guide).".into());
        }
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let redirect = format!("http://127.0.0.1:{}", listener.local_addr().map_err(|e| e.to_string())?.port());
        let (verifier, state) = (random()?, random()?);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        win::open_url(&format!(
            "https://accounts.google.com/o/oauth2/v2/auth?response_type=code&client_id={}&redirect_uri={}&scope={}&code_challenge={challenge}&code_challenge_method=S256&state={state}&access_type=offline&prompt=consent",
            encode(id), encode(&redirect), encode(GOOGLE_SCOPE)
        ));
        self.state.lock().unwrap().status[1] = "Finish signing in in your browser.".into();

        let deadline = Instant::now() + Duration::from_secs(300);
        let code = loop {
            if self.cancelled(Platform::YouTube) {
                return Err("Cancelled.".into());
            }
            if Instant::now() > deadline {
                return Err("Sign-in timed out.".into());
            }
            let Ok((mut socket, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            let _ = socket.set_nonblocking(false);
            let _ = socket.set_read_timeout(Some(Duration::from_secs(3)));
            let mut buf = [0u8; 8192];
            let n = socket.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).into_owned();
            let query = request.split_whitespace().nth(1).and_then(|p| p.split_once('?')).map(|p| p.1.to_owned()).unwrap_or_default();
            let param = |name: &str| query.split('&').filter_map(|kv| kv.split_once('=')).find(|kv| kv.0 == name).map(|kv| decode(kv.1));
            // Ignore anything that is not the reply to this exact sign-in.
            if param("state").as_deref() != Some(state.as_str()) {
                let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                continue;
            }
            let page = "<!doctype html><meta charset=utf-8><body style='font-family:Segoe UI;background:#111;color:#fff;text-align:center;padding-top:20vh'><h2>You can close this tab and return to EmberStream.</h2>";
            let _ = write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len());
            match param("code") {
                Some(code) => break code,
                None => return Err(format!("Google said: {}", param("error").unwrap_or_default())),
            }
        };

        let t = read(http().post("https://oauth2.googleapis.com/token").send_form(&[
            ("client_id", id),
            ("client_secret", secret),
            ("code", &code),
            ("code_verifier", &verifier),
            ("grant_type", "authorization_code"),
            ("redirect_uri", &redirect),
        ]))?;
        let access = text(&t["access_token"])?;
        let channels = read(http().get(&format!("{YT}/channels?part=snippet&mine=true")).set("Authorization", &format!("Bearer {access}")).call())?;
        let channel = &channels["items"][0];
        Ok(Login {
            name: text(&channel["snippet"]["title"]).map_err(|_| "That Google account has no YouTube channel.".to_string())?,
            user_id: text(&channel["id"])?,
            access,
            refresh: text(&t["refresh_token"])?,
            expires: now() + t["expires_in"].as_u64().unwrap_or(3600),
        })
    }

    /// A login with a fresh access token.
    fn login(&self, p: Platform, c: &Config) -> Result<Login, String> {
        let _one_at_a_time = self.refreshing.lock().unwrap();
        let login = {
            let s = self.state.lock().unwrap();
            match p {
                Platform::Twitch => s.saved.twitch.clone(),
                Platform::YouTube => s.saved.youtube.clone(),
            }
        }
        .ok_or("not signed in")?;
        if login.expires > now() + 120 {
            return Ok(login);
        }
        let mut form = vec![("grant_type", "refresh_token"), ("refresh_token", login.refresh.as_str())];
        let url = match p {
            Platform::Twitch => {
                form.push(("client_id", c.twitch_client_id.trim()));
                "https://id.twitch.tv/oauth2/token"
            }
            Platform::YouTube => {
                form.push(("client_id", c.google_client_id.trim()));
                form.push(("client_secret", c.google_client_secret.trim()));
                "https://oauth2.googleapis.com/token"
            }
        };
        let t = read(http().post(url).send_form(&form)).map_err(|e| format!("sign in again ({e})"))?;
        let mut fresh = login.clone();
        fresh.access = text(&t["access_token"])?;
        if let Some(r) = t["refresh_token"].as_str() {
            fresh.refresh = r.to_owned();
        }
        fresh.expires = now() + t["expires_in"].as_u64().unwrap_or(3600);
        self.store(p, Some(fresh.clone()));
        Ok(fresh)
    }

    fn twitch(&self, c: &Config, method: &str, path: &str) -> Result<(ureq::Request, Login), String> {
        let login = self.login(Platform::Twitch, c)?;
        let request = http()
            .request(method, &format!("https://api.twitch.tv/helix/{path}"))
            .set("Client-Id", c.twitch_client_id.trim())
            .set("Authorization", &format!("Bearer {}", login.access));
        Ok((request, login))
    }

    fn youtube(&self, c: &Config, method: &str, path: &str) -> Result<ureq::Request, String> {
        let login = self.login(Platform::YouTube, c)?;
        Ok(http().request(method, &format!("{YT}/{path}")).set("Authorization", &format!("Bearer {}", login.access)))
    }

    pub fn search_categories(&self, c: &Config, query: String) {
        let (me, c) = (self.clone(), c.clone());
        std::thread::spawn(move || {
            let result = me
                .twitch(&c, "GET", &format!("search/categories?first=8&query={}", encode(&query)))
                .and_then(|(r, _)| read(r.call()));
            let mut s = me.state.lock().unwrap();
            match result {
                Ok(v) => {
                    s.categories = v["data"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|x| Some((x["id"].as_str()?.to_owned(), x["name"].as_str()?.to_owned())))
                        .collect();
                    s.status[0] = if s.categories.is_empty() { "No category found.".into() } else { String::new() };
                }
                Err(e) => s.status[0] = e,
            }
        });
    }

    fn update_twitch(&self, c: &Config, m: &StreamMeta) -> Result<(), String> {
        let mut body = json!({ "title": m.title.chars().take(140).collect::<String>() });
        if !m.category_id.is_empty() {
            body["game_id"] = json!(m.category_id);
        }
        // Twitch tags allow letters and numbers only, 25 characters, 10 tags.
        let tags: Vec<String> = m
            .tags
            .split(',')
            .map(|t| t.chars().filter(|c| c.is_alphanumeric()).take(25).collect::<String>())
            .filter(|t| !t.is_empty())
            .take(10)
            .collect();
        if !tags.is_empty() {
            body["tags"] = json!(tags);
        }
        let login = self.login(Platform::Twitch, c)?;
        let (request, _) = self.twitch(c, "PATCH", &format!("channels?broadcaster_id={}", login.user_id))?;
        read(request.send_json(body)).map(|_| ())
    }

    /// Set the channel details and fetch the stream key.
    pub fn prepare_twitch(&self, c: &Config) -> Result<(String, Option<String>), String> {
        // A rejected title or tag should not stop the stream.
        let warning = self.update_twitch(c, &c.meta).err().map(|e| format!("Twitch title not updated: {e}"));
        let login = self.login(Platform::Twitch, c)?;
        let (request, _) = self.twitch(c, "GET", &format!("streams/key?broadcaster_id={}", login.user_id))?;
        let key = text(&read(request.call())?["data"][0]["stream_key"])?;
        Ok((key, warning))
    }

    fn snippet(m: &StreamMeta, start: &str) -> Value {
        let clean = |s: &str, max: usize| s.chars().filter(|c| *c != '<' && *c != '>').take(max).collect::<String>();
        json!({ "title": clean(&m.title, 100), "description": clean(&m.description, 5000), "scheduledStartTime": start })
    }

    /// Create a broadcast and a stream, bind them, and return (server, key).
    pub fn prepare_youtube(&self, c: &Config) -> Result<(String, String), String> {
        let start = timestamp(now() + 5);
        let broadcast = read(self.youtube(c, "POST", "liveBroadcasts?part=snippet,status,contentDetails")?.send_json(json!({
            "snippet": Self::snippet(&c.meta, &start),
            "status": { "privacyStatus": c.meta.privacy, "selfDeclaredMadeForKids": c.meta.made_for_kids },
            "contentDetails": { "enableAutoStart": true, "enableAutoStop": true, "monitorStream": { "enableMonitorStream": false } },
        })))?;
        let broadcast_id = text(&broadcast["id"])?;
        let stream = read(self.youtube(c, "POST", "liveStreams?part=snippet,cdn,contentDetails")?.send_json(json!({
            "snippet": { "title": "EmberStream" },
            "cdn": { "frameRate": "variable", "resolution": "variable", "ingestionType": "rtmp" },
            "contentDetails": { "isReusable": false },
        })))?;
        let stream_id = text(&stream["id"])?;
        read(self
            .youtube(c, "POST", &format!("liveBroadcasts/bind?part=id&id={}&streamId={}", encode(&broadcast_id), encode(&stream_id)))?
            .set("Content-Length", "0")
            .call())?;
        let info = &stream["cdn"]["ingestionInfo"];
        let server = text(&info["rtmpsIngestionAddress"]).or_else(|_| text(&info["ingestionAddress"]))?;
        let key = text(&info["streamName"])?;
        self.state.lock().unwrap().broadcast = Some((broadcast_id, start));
        Ok((server, key))
    }

    /// Push edited details to whatever is connected, while live or not.
    pub fn apply_details(&self, c: &Config, done: std::sync::mpsc::Sender<String>) {
        let (me, c) = (self.clone(), c.clone());
        std::thread::spawn(move || {
            let mut results = vec![];
            if me.name(Platform::Twitch).is_some() {
                results.push(match me.update_twitch(&c, &c.meta) {
                    Ok(()) => "Twitch updated".into(),
                    Err(e) => format!("Twitch: {e}"),
                });
            }
            let broadcast = me.state.lock().unwrap().broadcast.clone();
            if let Some((id, start)) = broadcast {
                let body = json!({
                    "id": id,
                    "snippet": Self::snippet(&c.meta, &start),
                    "status": { "privacyStatus": c.meta.privacy },
                });
                let result = me.youtube(&c, "PUT", "liveBroadcasts?part=snippet,status").and_then(|r| read(r.send_json(body)));
                results.push(match result {
                    Ok(_) => "YouTube updated".into(),
                    Err(e) => format!("YouTube: {e}"),
                });
            }
            if results.is_empty() {
                results.push("Saved. YouTube gets these details when you go live.".into());
            }
            let _ = done.send(results.join(" · "));
        });
    }
}
