#!/usr/bin/env python3
import argparse
import asyncio
import json
import os
import shutil
import sys
import traceback
from pathlib import Path
from urllib.parse import parse_qs, unquote, urlparse

from playwright.async_api import async_playwright

LOCKED_CHROME_FILES = {
    "SingletonLock",
    "SingletonSocket",
    "SingletonCookie",
    "lockfile",
}

PREFERRED_CHROME_COMMANDS = (
    "google-chrome-stable",
    "google-chrome",
    "chrome",
    "/opt/google/chrome/google-chrome",
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
)

AUDIO_ITAGS = {"139", "140", "141", "171", "249", "250", "251"}
AUDIO_ITAG_PRIORITY = ("251", "250", "249", "141", "140", "139", "171")
VIDEO_ITAG_PRIORITY = (
    "401", "400", "399", "398", "397", "396", "395", "394",
    "315", "308", "303", "313", "271", "302", "299", "298",
    "248", "247", "244", "243", "242", "137", "136", "135",
    "134", "133", "160", "278", "22", "18",
)
ITAG_LABELS = {
    "251": "opus 160k", "250": "opus 64k", "249": "opus 48k",
    "141": "aac 256k", "140": "aac 128k", "139": "aac 48k",
    "401": "4K av1", "400": "4K av1", "315": "4K vp9", "313": "4K vp9",
    "308": "1440p60", "303": "1440p", "271": "1440p", "302": "1080p60",
    "299": "1080p60", "298": "720p60", "137": "1080p", "136": "720p",
    "135": "480p", "134": "360p", "133": "240p", "160": "144p",
}


def classify_stream_url(url: str) -> str | None:
    if "videoplayback" not in url:
        return None

    params = parse_qs(urlparse(url).query)
    mime = unquote(params.get("mime", [""])[0]).lower()
    itag = params.get("itag", [""])[0]

    if mime.startswith("audio/") or itag in AUDIO_ITAGS:
        return "audio"
    if mime.startswith("video/"):
        return "video"
    if itag.isdigit() and itag not in AUDIO_ITAGS:
        return "video"
    return None


def stream_params(url: str) -> dict[str, str]:
    params = parse_qs(urlparse(url).query)
    return {
        "itag": params.get("itag", [""])[0],
        "mime": unquote(params.get("mime", [""])[0]).lower(),
        "clen": params.get("clen", [""])[0],
    }


def itag_rank(url: str, priority: tuple[str, ...]) -> int:
    itag = stream_params(url)["itag"]
    if itag in priority:
        return priority.index(itag)
    return len(priority)


def video_itag_rank(url: str) -> int:
    return itag_rank(url, VIDEO_ITAG_PRIORITY)


def audio_itag_rank(url: str) -> int:
    return itag_rank(url, AUDIO_ITAG_PRIORITY)


def stream_size_hint(url: str) -> int:
    clen = stream_params(url)["clen"]
    return int(clen) if clen.isdigit() else 0


def should_replace_stream(current: str | None, candidate: str, priority: tuple[str, ...]) -> bool:
    if not current:
        return True

    current_rank = itag_rank(current, priority)
    candidate_rank = itag_rank(candidate, priority)
    if candidate_rank < current_rank:
        return True
    if candidate_rank > current_rank:
        return False

    return stream_size_hint(candidate) > stream_size_hint(current)


def stream_label(url: str, stream_type: str) -> str:
    params = stream_params(url)
    itag = params["itag"] or "unknown"
    mime = params["mime"] or "unknown"
    quality = ITAG_LABELS.get(itag, "")
    suffix = f", {quality}" if quality else ""
    return f"{stream_type} itag={itag}{suffix}, mime={mime}"


async def try_raise_quality(page) -> None:
    for selector in (
        '[aria-label*="Quality"]',
        '[data-tooltip*="Quality"]',
        'button[aria-label*="Settings"]',
        '[aria-label*="Settings"]',
    ):
        try:
            await page.click(selector, timeout=1500)
            await page.wait_for_timeout(400)
            for quality in ("2160", "1440", "1080", "720", "480"):
                option = page.locator(
                    f'[role="menuitem"]:has-text("{quality}"), '
                    f'[role="menuitemradio"]:has-text("{quality}"), '
                    f'text="{quality}p"'
                ).first
                if await option.count() > 0:
                    await option.click(timeout=1500)
                    print(f"QUALITY:{quality}", flush=True)
                    return
        except Exception:
            pass


async def try_start_playback(page) -> None:
    for selector in (
        '[data-tooltip="Play"]',
        '[aria-label="Play"]',
        'button[title="Play"]',
        '[role="button"][aria-label*="Play"]',
        "video",
    ):
        try:
            await page.click(selector, timeout=2000)
            print("PLAY_CLICKED", flush=True)
            return
        except Exception:
            pass

    try:
        await page.evaluate(
            """() => {
                const video = document.querySelector('video');
                if (video) {
                    video.muted = true;
                    void video.play();
                }
            }"""
        )
        print("PLAY_CLICKED", flush=True)
    except Exception:
        pass


def ignore_locked_files(_dir, names):
    return [
        name for name in names
        if name in LOCKED_CHROME_FILES or name.endswith(".lock")
    ]


def find_google_chrome() -> str:
    override = os.environ.get("MEDIABRIDGE_CHROME_PATH")
    if override:
        path = Path(override)
        if path.exists():
            return str(path.resolve())
        raise RuntimeError(f"MEDIABRIDGE_CHROME_PATH does not exist: {override}")

    if sys.platform == "darwin":
        mac_candidates = [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
        ]
        for candidate in mac_candidates:
            path = Path(candidate)
            if path.exists():
                return str(path.resolve())

    if sys.platform == "win32":
        local_app_data = os.environ.get("LOCALAPPDATA")
        if local_app_data:
            win_candidate = Path(local_app_data) / "Google" / "Chrome" / "Application" / "chrome.exe"
            if win_candidate.exists():
                return str(win_candidate.resolve())
        for candidate in (
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        ):
            path = Path(candidate)
            if path.exists():
                return str(path.resolve())

    for candidate in PREFERRED_CHROME_COMMANDS:
        path = shutil.which(candidate) if not str(candidate).startswith(("/", "\\", "C:")) else candidate
        if not path:
            continue

        resolved = Path(path).resolve()
        if not resolved.exists():
            continue

        name = resolved.name.lower()
        if "chromium" in name and name not in {"google-chrome", "chrome.exe", "google chrome"}:
            continue

        return str(resolved)

    raise RuntimeError(
        "Google Chrome not found. Install Google Chrome or set MEDIABRIDGE_CHROME_PATH."
    )


def clear_singleton_locks(*directories: Path) -> None:
    for directory in directories:
        for name in LOCKED_CHROME_FILES:
            lock = directory / name
            try:
                if lock.exists() or lock.is_symlink():
                    lock.unlink()
            except OSError:
                pass


def session_dir_for(profile_path: Path) -> Path:
    session_key = profile_path.name.replace(" ", "_")
    if sys.platform == "darwin":
        base = Path.home() / "Library" / "Caches" / "mediabridge" / "chrome-sessions"
    elif sys.platform == "win32":
        local_app_data = os.environ.get("LOCALAPPDATA", str(Path.home()))
        base = Path(local_app_data) / "mediabridge" / "chrome-sessions"
    else:
        base = Path.home() / ".cache" / "mediabridge" / "chrome-sessions"
    return base / session_key


def seed_session(profile_path: Path) -> tuple[Path, str]:
    chrome_dir = profile_path.parent
    profile_name = profile_path.name
    session_dir = session_dir_for(profile_path)
    profile_dest = session_dir / profile_name

    if profile_dest.joinpath("Preferences").exists():
        print("SESSION:REUSED", flush=True)
        return session_dir, profile_name

    session_dir.mkdir(parents=True, exist_ok=True)

    local_state = chrome_dir / "Local State"
    if local_state.exists():
        shutil.copy2(local_state, session_dir / "Local State")

    shutil.copytree(profile_path, profile_dest, ignore=ignore_locked_files)
    print("SESSION:SEEDED", flush=True)
    return session_dir, profile_name


async def capture(profile_path: Path, url: str) -> dict:
    session_dir, profile_name = seed_session(profile_path)
    profile_dir = session_dir / profile_name
    clear_singleton_locks(session_dir, profile_dir)
    chrome_path = find_google_chrome()
    print(f"BROWSER:using:{chrome_path}", flush=True)

    streams = {
        "audio": None,
        "video": None,
        "cookies": "",
        "audio_label": None,
        "video_label": None,
    }

    async def intercept(route, request):
        request_url = request.url
        stream_type = classify_stream_url(request_url)
        if not stream_type:
            await route.continue_()
            return

        clean = request_url.split("&range=")[0]

        if stream_type == "audio":
            if should_replace_stream(streams["audio"], clean, AUDIO_ITAG_PRIORITY):
                streams["audio"] = clean
                streams["audio_label"] = stream_label(clean, "audio")
                print(f"AUDIO:{clean}", flush=True)
                print(f"AUDIO_META:{streams['audio_label']}", flush=True)
        elif stream_type == "video":
            if should_replace_stream(streams["video"], clean, VIDEO_ITAG_PRIORITY):
                streams["video"] = clean
                streams["video_label"] = stream_label(clean, "video")
                print(f"VIDEO:{clean}", flush=True)
                print(f"VIDEO_META:{streams['video_label']}", flush=True)

        await route.continue_()

    async with async_playwright() as playwright:
        launch_args = {
            "user_data_dir": str(session_dir),
            "headless": False,
            "executable_path": chrome_path,
            "args": [
                f"--profile-directory={profile_name}",
                "--disable-blink-features=AutomationControlled",
                "--no-first-run",
                "--no-default-browser-check",
            ],
        }

        print("BROWSER:launching", flush=True)
        context = await playwright.chromium.launch_persistent_context(**launch_args)
        print("BROWSER:ready", flush=True)

        await context.route("**/*", intercept)

        if context.pages:
            page = context.pages[0]
            for extra_page in context.pages[1:]:
                await extra_page.close()
        else:
            page = await context.new_page()

        await page.goto(url, wait_until="domcontentloaded", timeout=60000)
        await try_start_playback(page)

        quality_grace_seconds = 8
        both_captured_at: int | None = None
        max_wait_seconds = 90

        for second in range(max_wait_seconds):
            if streams["audio"] and streams["video"]:
                if both_captured_at is None:
                    both_captured_at = second
                    print(f"STREAMS_READY:{quality_grace_seconds}", flush=True)
                elif second - both_captured_at >= quality_grace_seconds:
                    print("STREAMS_READY:done", flush=True)
                    break
            else:
                both_captured_at = None

            if second % 5 == 0:
                print(f"WAITING:{second}", flush=True)
                if second in (5, 15, 30, 45, 60):
                    await try_start_playback(page)
                if both_captured_at is None and second in (10, 20, 35, 50):
                    await try_raise_quality(page)
            await asyncio.sleep(1)

        cookie_entries = await context.cookies(
            [
                "https://drive.google.com",
                "https://youtube.googleapis.com",
                "https://accounts.google.com",
                "https://www.google.com",
            ]
        )
        preferred_order = (
            "__Secure-3PAPISID",
            "__Secure-3PSID",
            "NID",
            "__Secure-3PSIDTS",
            "__Secure-3PSIDCC",
        )
        cookie_map = {entry["name"]: entry["value"] for entry in cookie_entries}
        cookie_parts = [
            f"{name}={cookie_map[name]}"
            for name in preferred_order
            if name in cookie_map
        ]
        if not cookie_parts:
            seen = set()
            for entry in cookie_entries:
                pair = f"{entry['name']}={entry['value']}"
                if pair in seen:
                    continue
                seen.add(pair)
                cookie_parts.append(pair)
        streams["cookies"] = "; ".join(cookie_parts)
        print(f"COOKIES:{len(cookie_parts)}", flush=True)

        await context.close()

    if not streams["audio"] or not streams["video"]:
        missing = []
        if not streams["audio"]:
            missing.append("audio")
        if not streams["video"]:
            missing.append("video")
        raise RuntimeError(
            "Could not capture "
            + " and ".join(missing)
            + " streams. Keep the Drive tab open and press play on the video."
        )

    return streams


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("profile_path")
    parser.add_argument("url")
    args = parser.parse_args()

    try:
        streams = asyncio.run(capture(Path(args.profile_path), args.url))
        print(json.dumps(streams), flush=True)
        return 0
    except Exception as exc:
        print(f"ERROR:{exc}", flush=True)
        traceback.print_exc()
        return 1


if __name__ == "__main__":
    sys.exit(main())
