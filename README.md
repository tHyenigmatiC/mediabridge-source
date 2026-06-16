# MediaBridge

**Bridge cloud media to your local archive.**

Cross-platform desktop app for personal media backup — batch archival of Google Drive videos you already have access to. Built with **Rust + Tauri 2**.

MediaBridge analyzes each video through your local Chrome profile, resolves source URLs, transfers audio and video in parallel, and merges the result into a single `.mp4`.

## Features

- **Cross-platform** — Linux (`.deb`, `.rpm`), Windows (`.exe`, `.msi`), macOS (`.dmg`)
- **First-run setup** — auto-downloads runtime dependencies (Chrome must be installed separately)
- **Chrome profile picker** — uses your signed-in Google account; no in-app Google login
- **Download queue** — add many videos, pause/resume, retry failed items, per-item logs
- **Transfer workers** — tune parallelism per file for shared vs. own Drive folders
- **CI releases** — GitHub Actions builds all platforms on tag push

## Tech stack

| Layer | Tools |
|-------|-------|
| Desktop shell | Rust, Tauri 2 |
| UI | JavaScript, Vite, HTML/CSS |
| Media probe | Python, Playwright, Google Chrome |
| Transfer / merge | aria2, FFmpeg |

## How it works

```
Paste Drive link → Analyze Media (Chrome + media probe)
                 → Transfer audio + video (parallel workers)
                 → Merge to .mp4 (FFmpeg)
                 → Save to download directory
```

Queue items run **one video at a time**. Each step emits progress to the UI and writes a detailed log you can open from Queue or History.

## Table of contents

- [Requirements](#requirements)
- [Supported platforms](#supported-platforms)
- [User guide](#user-guide)
- [Install](#install)
- [Development](#development-optional)
- [Environment overrides](#environment-overrides)
- [Cache locations](#cache-locations)
- [Disclaimer](#disclaimer)

## Requirements

- **Google Chrome** installed and signed in to the Google account that can access the files
- Internet connection on first launch (dependencies are downloaded automatically)

Everything else is installed for you on first run:

| Tool | Source |
|------|--------|
| Python + Playwright | [Astral standalone Python](https://github.com/astral-sh/python-build-standalone) |
| FFmpeg + ffprobe | [BtbN FFmpeg builds](https://github.com/BtbN/FFmpeg-Builds) |
| aria2 | Windows: official release; Linux: Debian `.deb`; macOS: Homebrew bottle |

## Supported platforms

- Linux (x86_64, arm64)
- macOS (Intel, Apple Silicon)
- Windows (x64)

---

## User guide

### 1. First launch

When you open the app for the first time:

1. A **setup screen** appears and downloads required dependencies.
2. Wait until all dependencies show **Ready** (except Chrome — you install that yourself).
3. If setup fails, check your internet connection and click **Retry Setup**.
4. If Chrome is missing, install [Google Chrome](https://www.google.com/chrome/) and sign in to your Google account, then click **Continue**.

You can re-run setup anytime from **Settings → Install / Verify Dependencies**.

### 2. Sign in to Google Chrome (important)

The app uses your **local Chrome profiles** — it does not ask for a Google password inside the app.

Before downloading:

1. Open **Google Chrome** normally.
2. Sign in to the Google account that has access to the shared Drive files.
3. If you use multiple accounts, use a separate Chrome profile for each (Chrome → profile icon → **Add** / switch profile).
4. Confirm you can open and play the Drive video in Chrome in that profile.

**Tip:** If a shared folder was shared with `you@gmail.com`, make sure that exact account is signed in to the Chrome profile you select in the app.

### 3. Download a video

1. Open the **Download** tab.
2. Paste a Google Drive video link, drag & drop it, or click the clipboard button.
   - Example: `https://drive.google.com/file/d/FILE_ID/view`
3. Click **Analyze Media**.
4. **Select your Chrome profile** (see next section).
5. A Chrome window opens briefly during analysis. Wait until **Audio** and **Video** both show **Ready ✓**.
6. Click **Add to Queue** (batch downloads) or **Download Now** (start immediately).
7. Open the **Queue** tab to watch progress. Finished files appear in **History**.

### 4. Select your Google account (Chrome profile)

After you click **Analyze Media**, the app shows Chrome profiles it found on your computer. Each card shows:

- **Profile name** (e.g. `Default`, `Profile 1`)
- **Email address(es)** signed in to that profile

**Click the profile** that matches the Google account with access to the file.

#### Skip profile selection every time

1. Go to **Settings**.
2. Under **Default Chrome Profile**, choose the profile you always use.
3. Next time you click **Analyze Media**, that profile is used automatically.

Set it back to **Ask every time** if you switch between Google accounts.

#### Profile not listed?

- Make sure you're signed in to Google in Chrome (not Chromium-only, unless supported).
- Close Chrome completely and try again.
- On Linux, profiles live in `~/.config/google-chrome`. On macOS: `~/Library/Application Support/Google/Chrome`. On Windows: `%LOCALAPPDATA%\Google\Chrome\User Data`.

### 5. Settings explained

Open **Settings** from the sidebar.

| Setting | What it does | Recommended |
|--------|----------------|-------------|
| **Download Directory** | Where finished `.mp4` files are saved | Default is your Downloads/mediabridge folder |
| **Transfer Workers** | Parallel workers **per file** (audio/video). Higher = faster but more load on Google. | **2–4** for shared folders; **4–8** for your own Drive |
| **Max Concurrent Downloads** | Stored in settings; queue currently processes **one video at a time** | Leave at 1–2 |
| **Rate Limit** | Stored in settings; **not yet applied** to transfers | **5–10 MB/s** when wired — use lower **Transfer Workers** for now |
| **Auto-start downloads** | Start queue automatically when items are added | On for hands-free batching |
| **Default Chrome Profile** | Auto-select Google account (see above) | Set once if you use one account |
| **Dependencies** | Status of Python, FFmpeg, aria2, Chrome | All green before downloading |

Settings save automatically when you change them.

#### Transfer Workers — how to choose

This is the most important performance setting.

- **1–2 workers** — Slowest, safest. Use if Google is throttling or blocking you.
- **3–4 workers** — Good default for **shared folders**.
- **6–8 workers** — Faster for your own Drive files.
- **12–16 workers** — Aggressive; may trigger quota errors on shared links.

**Rule of thumb for shared folders:** start at **2–4 workers**, download **10–15 videos per day**, pause if you see errors or captchas.

### 6. Queue and History

**Queue**

- Shows active and pending downloads with progress for audio, video, and merge steps.
- **Pause Queue / Resume Queue** — stop or continue processing the list.
- Per-item actions: pause, resume, cancel, remove, view details.
- **Clear Queue** — remove finished items from the queue view.

**History**

- Past downloads with status (completed, failed, cancelled).
- **Retry** failed items from history.
- **Delete** old entries.

Click **View details** on any item to see the full log.

### 7. Batch downloading many videos

1. Analyze media for the first video → **Add to Queue**.
2. Repeat for more links (or paste the next link after each add).
3. The queue runs **one video at a time** automatically if **Auto-start** is on.
4. Use **Pause Queue** when you want to stop for the day.

For large shared folders (50+ videos), pace yourself to avoid Google quota limits.

### 8. Troubleshooting

| Problem | What to try |
|--------|-------------|
| No Chrome profiles found | Install Google Chrome and sign in to Google |
| Media analysis failed | Re-open the link in Chrome manually; sign in if prompted |
| Playwright / dependency errors | **Settings → Install / Verify Dependencies** |
| Download quota exceeded | Wait 24 hours; lower **Transfer Workers**; download fewer per day |
| Expired source / 403 errors | Analyze media again (URLs expire quickly) |
| Wrong account / no access | Select the correct Chrome profile or sign in to the right Google account in Chrome |

---

## Install

### Download a release

Pre-built installers for Linux, Windows, and macOS are attached to **GitHub Releases** when you publish a version tag (e.g. `v1.0.0`).

### Run from source

```bash
pnpm install
pnpm tauri dev
```

On first launch, the app downloads its dependencies and shows a setup screen.

### Build locally (Linux only)

From Ubuntu/Debian you can build **Linux** installers:

```bash
pnpm tauri build
```

Output: `src-tauri/target/release/bundle/deb/` and `rpm/`.

You **cannot** build Windows `.exe` or macOS `.dmg` on Linux — use GitHub Actions below.

### Build Windows + macOS + Linux (GitHub Actions)

The workflow in `.github/workflows/build.yml` builds all platforms:

| Platform | Output |
|----------|--------|
| Linux x64 | `.deb`, `.rpm` |
| Windows x64 | `.exe` (NSIS), `.msi` |
| macOS Apple Silicon | `.dmg` |
| macOS Intel | `.dmg` |

**Option A — Manual build (download artifacts, no release):**

1. Push your repo to GitHub
2. Go to **Actions → Build Releases → Run workflow**
3. When finished, open each job → **Artifacts** → download

**Option B — Tagged release (installers attached to GitHub Release):**

```bash
git tag v1.0.0
git push origin v1.0.0
```

**One-time GitHub setting:** Repo **Settings → Actions → General → Workflow permissions** → enable **Read and write permissions**.

**Note:** macOS/Windows builds from CI are **unsigned**. Users may need to allow the app in security settings (Windows SmartScreen, macOS “Open anyway”).

---

## Development (optional)

### Prerequisites

- Node.js 22+ and [pnpm](https://pnpm.io/)
- Rust stable (`rustup`)
- Linux only: `libwebkit2gtk-4.1-dev`, `libappindicator3-dev`, `librsvg2-dev`, `patchelf`

### Project layout

```
src/                 # Frontend (Vite, main.js, index.html, styles.css)
src-tauri/src/       # Rust backend (commands, queue, deps, media_tools)
src-tauri/scripts/   # media_probe.py (bundled as a Tauri resource)
.github/workflows/   # Cross-platform CI builds
```

### Local Python virtualenv

Use a dev venv instead of the auto-managed runtime:

```bash
pnpm setup:python
```

The app uses `.venv` when present, otherwise the managed Python runtime from first-run setup.

## Environment overrides

- `MEDIABRIDGE_PYTHON` — custom Python executable
- `MEDIABRIDGE_CHROME_PATH` — custom Google Chrome binary

## Cache locations

Dependencies and Chrome session copies are stored under:

- Linux: `~/.cache/mediabridge/`
- macOS: `~/Library/Caches/mediabridge/`
- Windows: `%LOCALAPPDATA%\mediabridge\`

## Disclaimer

Not affiliated with Google. Only download files you have legal access to. You are responsible for complying with Google’s Terms of Service.

## License

MIT
