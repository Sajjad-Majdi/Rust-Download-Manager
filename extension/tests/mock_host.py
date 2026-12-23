#!/usr/bin/env python3
"""
Mock RDM native messaging host for automated browser tests.
Speaks the exact Chrome/Edge Native Messaging wire protocol (4-byte LE length + JSON)
and the RDM CONTRACT.md v1 protocol (ping, show, offer, add, formats, component, catch_settings).
"""
import json
import os
import struct
import sys
import time

STATE_DIR = os.environ.get("RDM_MOCK_DIR", "/tmp/rdm-mock-host")
LOG_PATH = os.path.join(STATE_DIR, "messages.jsonl")
CFG_PATH = os.path.join(STATE_DIR, "config.json")
os.makedirs(STATE_DIR, exist_ok=True)


def load_cfg():
    default = {
        "mode": "take",  # take | decline | crash | not_running
        "component_installed": False,
        "catch_settings": {
            "on": True,
            "min_size_mb": 1,
            "types": "zip mp4 pdf exe rar 7z mp3 m4a mkv bin",
            "exclude_sites": "",
            "ask_each": False,
        },
    }
    try:
        with open(CFG_PATH, "r", encoding="utf-8") as f:
            data = json.load(f)
            default.update(data)
    except Exception:
        pass
    return default


def save_cfg(cfg):
    tmp = CFG_PATH + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(cfg, f)
    os.replace(tmp, CFG_PATH)


def log_msg(entry):
    try:
        with open(LOG_PATH, "a", encoding="utf-8") as f:
            f.write(json.dumps(entry, ensure_ascii=False) + "\n")
    except Exception:
        pass


def read_message():
    raw_len = sys.stdin.buffer.read(4)
    if len(raw_len) < 4:
        return None
    msg_len = struct.unpack("<I", raw_len)[0]
    if msg_len > 16 * 1024 * 1024:
        return None
    payload = sys.stdin.buffer.read(msg_len)
    if len(payload) < msg_len:
        return None
    return json.loads(payload.decode("utf-8"))


def write_message(obj):
    raw = json.dumps(obj, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(struct.pack("<I", len(raw)))
    sys.stdout.buffer.write(raw)
    sys.stdout.buffer.flush()


def handle(msg):
    cfg = load_cfg()
    t = msg.get("type", "")
    log_msg({"at": time.time(), "pid": os.getpid(), "req": msg})

    if t == "ping":
        if cfg.get("mode") == "not_running":
            return {"v": 1, "ok": False, "outcome": "failed", "reason": "not_running", "error": "RDM is not running"}
        return {
            "v": 1,
            "ok": True,
            "data": {
                "app": "rdm-mock",
                "version": "0.2.0",
                "protocol": 1,
                "features": ["post", "media", "formats", "component", "catch_settings", "proxy"],
            },
        }

    if t == "show":
        return {"v": 1, "ok": True}

    if t == "catch_settings":
        if isinstance(msg.get("set"), dict):
            cfg["catch_settings"].update(msg["set"])
            save_cfg(cfg)
        return {"v": 1, "ok": True, "data": cfg["catch_settings"]}

    if t == "component":
        action = msg.get("action", "status")
        if action == "install":
            cfg["component_installed"] = True
            save_cfg(cfg)
            return {"v": 1, "ok": True, "data": {"ready": True}}
        if cfg.get("component_installed"):
            return {"v": 1, "ok": True, "data": {"ready": True}}
        return {"v": 1, "ok": False, "outcome": "failed", "reason": "needs_component", "data": {"component": "yt-helper", "size": 12500000}}

    if t == "formats":
        if not cfg.get("component_installed"):
            return {
                "v": 1,
                "ok": False,
                "outcome": "failed",
                "reason": "needs_component",
                "data": {"component": "yt-helper", "size": 12500000},
            }
        item = msg.get("item") or {}
        title = (item.get("media") or {}).get("title") or "Mock Video"
        return {
            "v": 1,
            "ok": True,
            "data": {
                "title": title,
                "duration": 212,
                "thumbnail": None,
                "rows": [
                    {"id": "137+140", "height": 1080, "fps": 30, "format": "MP4", "size": 45000000, "approx": True, "audio_only": False, "note": ""},
                    {"id": "136+140", "height": 720, "fps": 30, "format": "MP4", "size": 22000000, "approx": True, "audio_only": False, "note": ""},
                    {"id": "140", "height": 0, "fps": 0, "format": "M4A", "size": 3400000, "approx": True, "audio_only": True, "note": ""},
                ],
                "more_later": False,
            },
        }

    if t == "offer":
        mode = cfg.get("mode", "take")
        if mode == "crash":
            sys.exit(1)
        if mode == "decline":
            return {"v": 1, "ok": False, "outcome": "declined", "reason": "user"}
        return {"v": 1, "ok": True, "outcome": "taken", "ids": [int(time.time() * 1000) % 100000]}

    if t == "add":
        items = msg.get("items") or []
        return {"v": 1, "ok": True, "outcome": "taken", "ids": list(range(1, len(items) + 1))}

    return {"v": 1, "ok": False, "outcome": "failed", "reason": "invalid", "error": f"unknown type: {t}"}


def main():
    while True:
        msg = read_message()
        if msg is None:
            break
        reply = handle(msg)
        write_message(reply)


if __name__ == "__main__":
    main()
