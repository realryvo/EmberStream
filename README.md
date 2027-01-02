# EmberStream

A small OBS-style streaming, multistreaming and recording app for Windows 10/11 (64-bit), written in Rust.

## Install (Windows 10 or 11)
Download **EmberStream-Setup.exe** and run it. It installs for your user only, so no
administrator password is needed. The app is not code-signed, so Windows may show
"Windows protected your PC": click **More info > Run anyway**. Remove it from
**Settings > Apps** like any other app; your settings and projects are kept.

## Tray and notifications
The window's close button keeps EmberStream running by the clock, so a stream or
recording carries on. Click the flame icon to open it, or right-click it and choose
**Quit**. You get a notification when you go live, lose a connection, finish an export
or have an update; if the window is hidden or behind your game, Windows shows it too.
Both can be turned off in **Settings > App**.

## Run it
1. Extract the whole zip to a folder (for example `C:\EmberStream`).
2. Double-click `EmberStream.exe`. If Windows SmartScreen appears (the app is not
   code-signed), click **More info > Run anyway**.
3. In the setup assistant (or the toolbar), click **Install FFmpeg** at the top and wait for
   "FFmpeg installed" (about a 200 MB download). FFmpeg does the capture and encoding.

## First launch
A loading window appears, then a setup assistant walks you through FFmpeg, your
screen, sound, platforms and quality, with music that you can switch off. **Skip setup**
jumps straight to the app, and **Settings > Run setup again** brings it back.

## Arrange your screen
Every box on the stream screen and in the editor is a panel:
- **Move:** drag its title bar. It snaps to the edges of other panels.
- **Resize:** drag any edge or corner.
- **Hide:** press the x. Bring it back from **Layout** at the top.
- **Layout > Lock panels** stops accidental moves; **Reset layout** starts over.

Your layout is saved. The icons on the left switch between **Home**, **Stream** and **Edit**.

## Set up your picture
4. Your main screen is already added to the **Main** scene.
5. In the **Sources** panel press **+ Add source** to add a screen, window, webcam, image,
   video, text or color block. Click a source to edit it in **Source properties**; its
   switch shows or hides it.
6. Drag a source in the preview to move it. Drag the orange dot to resize
   (hold Shift to stretch freely). **Corner** puts a webcam bottom right.
7. **Forward / Back** change which source is in front.

## Set up sound
8. In the **Audio mixer** panel, leave both on **Default**, or pick your speakers/headset
   (Desktop) and your microphone (Mic). Talk and check the meter moves.

## Capture one app's sound (game, Spotify, Discord)
Open the app first. Press **+ Add source**, then click its **App audio** card. It
appears in the **Audio mixer** with its own volume, mute and meter. Desktop audio already
contains every app, so click **Mute desktop** to avoid hearing it twice. Your viewers
then hear only the apps you added, plus your mic. Needs Windows 10 version 2004 or newer.

## Clean up your mic
In the **Audio mixer**, **Noise suppression** (on by default) removes fan hiss and
much of the keyboard noise. Turn on **Noise gate** to silence the mic when you are not
talking: raise the dB slider until typing no longer moves the mic meter, but speech does.

## Encoder and stream health
**Settings > Encoder > Auto** tests your graphics card (NVIDIA, AMD, Intel) and uses it,
falling back to the CPU. While streaming or recording, the bottom bar shows a live graph.
Click it for late frames, bitrate and the upload queue.
- **Upload is struggling:** lower the video bitrate.
- **PC is struggling:** lower the resolution or frame rate.

## Edit videos
The app opens on a choice: **Record or stream** or **Edit videos**.
1. Press **Import** (or drag files in). Videos and photos are added to the timeline
   and listed in **Media**, where a click adds one again.
2. Drag a clip to reorder it, drag its edges to trim, press **S** to split at the red playhead.
3. Select a clip to set speed, volume, crossfade and fades, a color filter, brightness,
   contrast, saturation, rotation and a title.
4. In **Project and music** choose the size (including vertical 9:16), frame rate and music.
5. **Space** plays. **Ctrl+Z** and **Ctrl+Y** undo and redo. **Export** saves an MP4.

The project is saved automatically. Your primary video track keeps the original
ripple-editing and crossfade workflow. The **0.10.0 Advanced Editor** also supports
independent, overlapping layers on top of that track:

- **+ Overlay** adds a video or image above the main track at the playhead (or
  right-click an imported media item and choose **Add as overlay at playhead**).
- **+ Audio** adds an independent audio track. Adjust its start, source trim,
  duration, volume and fades in **Clip / Layer**. Multiple tracks are mixed together.
- **+ Caption** adds timed text, with adjustable color, position, size and opacity.
- Drag each layer along its lane to move it. Select a layer to edit, duplicate or
  delete it. **Send back / Bring front** changes the stacking order of visual layers.
- Overlays support picture-in-picture, opacity, green-screen removal and simple
  position animation between start and end coordinates. Overlay videos are silent;
  use an audio layer to include their sound.
- Layers use absolute times and are clipped to the main video's duration. Add or
  extend the main video if you need a longer timeline. Layer changes are saved with
  the project and participate in undo/redo; previous project files still open.

Preview and MP4 export share the same composition. For long projects with many
layers, preview seeking may take longer because all layer timing is evaluated
from the beginning of the timeline.

## Play a video file
Choose **+ Add source > Video file** and pick a file (or drag one onto the window while
the source is selected). Set **Loop**, **Restart** and **Volume** in **Source properties**. It plays
whenever it is visible in the current scene, and starts over when you switch back to it.
You hear it too; turn off
**Hear videos on my speakers** in the Audio mixer if you only want viewers to hear it.

## Automatic updates
Copies downloaded from the GitHub **Releases** page update themselves. At launch a new
version is downloaded and installed on the loading screen. If the app is already open, an
**Update ready** button appears: click it and the app restarts into the new version.
It never installs while you are live or recording. Keep the exe in a folder you can write
to, such as Desktop or Documents, not Program Files.

### Publishing an update
1. Raise `version` in `Cargo.toml`, and run a build so `Cargo.lock` matches.
2. Commit and push to `main`.
3. On GitHub open **Actions > release > Run workflow**. It builds the exe and publishes the release.

The repository must be **public**, or other PCs cannot download the update.

## Test with a recording first
9. Click **Record**, talk and play a sound for 10 seconds, then click **Stop**.
10. Open your Videos folder and play the `.mkv` (VLC plays it).

## Connect Twitch (one time, about 3 minutes)
Signing in needs a free "app ID" that belongs to you.
1. Turn on two-factor authentication on your Twitch account.
2. Open https://dev.twitch.tv/console/apps and click **Register Your Application**.
3. Name: anything unique. OAuth Redirect URL: `http://localhost`.
   Category: **Broadcaster Suite**. Client Type: **Public**.
4. Copy the **Client ID** into EmberStream > **Settings** > Twitch Client ID.
5. In the **Stream to** panel, click **Sign in with Twitch**, and enter the code shown.

## Connect YouTube (one time, about 10 minutes)
1. Open https://console.cloud.google.com and create a project.
2. Search for **YouTube Data API v3** and click **Enable**.
3. Open **Google Auth Platform**. Fill in the app name and your email, choose
   **External**, and under **Audience** add your Google account as a test user.
4. Under **Clients**, create a client of type **Desktop app**. Copy the Client ID and
   secret straight away into EmberStream > **Settings**.
5. In the **Stream to** panel, click **Sign in with YouTube** and allow access.
   Google warns that the app is unverified; it is your own app, so continue.
6. Your channel must have live streaming enabled (youtube.com/features). The first
   activation can take 24 hours.

While the Google project is in **Testing**, the sign-in expires every 7 days. Choosing
**Publish app** under Audience removes that limit.

If you would rather not do this, skip both and use **or paste a stream key**.

## Go live
1. **Stream details** panel: set the title. YouTube also gets the description, visibility and
   "made for kids". Twitch also gets the category and tags (Twitch has no description).
2. **Stream to** panel: switch on every platform you want. Kick and Custom need the
   server URL and stream key from their dashboard.
3. Click **Go Live**. The bottom bar shows each platform: **sending**, **reconnecting**
   or **failed** (hover for the reason). **Sending** means data is going out; check the
   platform's dashboard to confirm you are live.
4. Change the title mid-stream with **Update details now**.
5. Switch scenes with a click or keys **1-9**. Click **End** when done.

**Multistreaming:** the video is encoded once, but upload adds up: 3 platforms at
4500 kbps need about 17 Mbps. Check each platform's simulcasting rules (Twitch has its own).

## Good settings
| Upload speed | Resolution / FPS | Video bitrate |
|---|---|---|
| 5 Mbps | 1280x720 / 30 | 3000 kbps |
| 8 Mbps | 1280x720 / 60 | 4500 kbps |
| 10+ Mbps | 1920x1080 / 60 | 6000 kbps |

Start at 720p30. This version mixes video on the CPU, so 1080p60 needs a fast PC.

## Troubleshooting
- **"falling behind!"**: lower the resolution or FPS, or switch Encoder to your GPU
  (NVENC, AMD, QuickSync). The GPU encoders need recent drivers.
- **A platform shows failed**: check its key and server URL, then hover its name
  at the bottom for the reason.
- **Black window capture**: use Screen capture and run the game in borderless
  windowed mode.
- **Mouse cursor flickers**: this happens only if the app falls back to the old capture
  method. Update Windows, and delete `%APPDATA%\EmberStream\ffmpeg.exe` then click
  **Install FFmpeg** again.
- **Hall-of-mirrors preview**: you're capturing the screen EmberStream is on. Normal.
- Settings, typed stream keys and the Google secret are in
  `%APPDATA%\EmberStream\config.json` (plain text, so don't share that file). Sign-in
  tokens are in `accounts.dat`, encrypted for your Windows account.

## What's new in 0.10.0 — Advanced Video Editor

- Independent video/image overlay, audio and caption tracks.
- Picture-in-picture, green screen, adjustable opacity, and start/end motion.
- Timed audio fades and mixed audio tracks.
- Improved timeline navigation and crossfade compatibility.
- New automated FFmpeg tests verify layer timing, compositing, chroma key, motion,
  export duration and audio timing.

## Build from source
Install Rust from https://rustup.rs, then in this folder run `cargo build --release`.
The exe appears in `target\release\`.

| File | What it does |
|---|---|
| `src/ui.rs` | Interface |
| `src/theme.rs` | Look and controls |
| `src/accounts.rs` | Twitch and YouTube sign-in |
| `src/video.rs` | Sources and compositor |
| `src/audio.rs` | Audio capture and mixer |
| `src/appaudio.rs` | Per-application audio |
| `src/denoise.rs` | Mic noise suppression and gate |
| `src/health.rs` | Stream health history |
| `src/update.rs` | Automatic updates |
| `src/media.rs` | Sound of video files |
| `src/project.rs` | Editor engine: timeline, preview, export |
| `src/editor.rs` | Start screen and editor UI |
| `src/output.rs` | Streaming and recording |
| `src/ffmpeg.rs` | Finding and downloading FFmpeg |
| `src/config.rs` | Saved settings |
| `src/win.rs` | Windows calls |

## Gaming captures (v0.11.1)

The new **Gaming** workspace is independent of the existing **Record or stream**
studio and **Edit videos** editor. It is off by default. Open Gaming, install FFmpeg
if needed, and turn on **Auto record games**. EmberStream detects supported
foreground game executable names (including Roblox, VRChat, Fortnite, Counter-Strike,
Minecraft Bedrock and more). **Manage games** lets you add an exact executable from
running windows or enter its name manually.

- The exact game window and process audio are captured using Windows Graphics
  Capture and Windows application loopback. No desktop, microphone, browser or
  Discord audio is added by default. The selected HWND is retained across alt-tab;
  switching to another window never changes the capture target. Some exclusive
  fullscreen, minimized, protected or anti-cheat games may not supply frames; try
  borderless/windowed mode with current FFmpeg. No desktop fallback is used.
- Close the game (or click **Stop & save session**) to save a recoverable MKV. Manual
  stop suppresses that session until the window closes or auto capture is toggled.
  Capture also stops when Studio starts streaming/recording, when the time cap or
  folder storage cap is reached, or when auto capture is turned off. No videos are
  automatically deleted. An interrupted .recording.mkv may appear as recovered.
- Choose 720p/1080p and 30/60 fps; Studio encoder selection is reused. Keep
  EmberStream running for automatic detection. You can minimize EmberStream or
  send it to the tray before launching a game. The background worker detects a
  watched game when it takes focus and saves the recording when it closes.
  Keep the game itself rendering so Windows can supply video frames.
- The searchable library shows finished gaming captures, compatible videos in the
  configured Studio recording folder, and imported videos. Cards resize with the
  window and load thumbnails for visible rows as you scroll. Play with the system
  video player, open any video in the editor, or create a 30/60/120-second highlight
  from the end of a saved session. This is full-session auto capture, not a rolling
  pre-event replay buffer or in-game overlay.
- Captures remain local. **Share** explicitly prepares and uploads a H.264/AAC,
  fast-start MP4 to your own server, then copies a direct URL. The **Shared** filter
  shows items with a share link. **Revoke** removes the server copy, not the local
  video. Files over 10 minutes or 150 MiB require a shorter highlight.

The included [self-hosted sharing server](share-server/README.md) provides token-
authenticated uploads, unlisted random URLs, byte-range playback, quotas and link
revocation. Deploy it behind public HTTPS before connecting it in **Sharing settings**.
Discord can display compatible direct MP4 links inline depending on its media proxy,
client and limits; playback in a browser is also supported. No public server is
configured by default, and the upload token is encrypted by Windows DPAPI when saved.

### Branded Windows setup

The setup EXE uses the studio's charcoal and ember theme, animated welcome and completion screens, an original ambient soundtrack (music can be muted), install location and an optional desktop shortcut. Setup runs the existing per-user NSIS engine silently and verifies the installed EXE against the build checksum before displaying success. No network connection is required to install. The uninstall entry and Start menu shortcut remain available. Close active recordings before updating.

To build the installer locally on Windows, build `cargo build --release --bin emberstream`, generate `EmberStream.exe.sha256`, and run `makensis` using `installer/EmberStream.nsi` with `VERSION`, `EXE`, and `OUT` (the output is the internal `EmberStream-install.exe`). Set `EMBERSTREAM_SETUP_PAYLOAD` to that engine's absolute path and `EMBERSTREAM_APP_SHA256` to the application SHA-256. Run `cargo build --release --bin emberstream-setup --features installer-ui` and rename the output to `EmberStream-Setup.exe`. The release workflow automates this and creates an unpublished draft. A setup build without the payload can preview the interface but cannot install.
