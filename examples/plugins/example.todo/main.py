#!/usr/bin/env python3
"""Minimal pi-rune plugin: a todo list panel over JSONL stdio."""
import json
import sys

items = [{"id": "1", "title": "Try pi-rune plugins", "done": False}]
settings = {"show_done": True, "heading": "Session todos", "density": "cozy"}


def send(message):
    sys.stdout.write(json.dumps(message, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def render():
    rows = []
    visible = [item for item in items if settings.get("show_done", True) or not item["done"]]
    for item in visible:
        rows.append({
            "type": "list",
            "key": "item-" + item["id"],
            "items": [{
                "id": item["id"],
                "title": item["title"],
                "note": "done" if item["done"] else "open",
            }],
            "selected": item["id"] if item["done"] else "",
            "action": "toggle",
        })
    send({
        "type": "render",
        "panel": "todo",
        "tree": {
            "type": "col",
            "gap": 10,
            "children": [
                {"type": "text", "text": str(settings.get("heading") or "Session todos"), "tone": "text"},
                {"type": "col", "gap": 4, "children": rows},
                {"type": "row", "gap": 6, "children": [
                    {"type": "input", "key": "new", "placeholder": "New task…"},
                    {"type": "button", "label": "Add", "action": "add", "variant": "contrast"},
                ]},
            ],
        },
    })


for line in sys.stdin:
    try:
        message = json.loads(line)
    except Exception:
        continue
    kind = message.get("type")
    if kind == "init":
        incoming = message.get("settings") or {}
        if isinstance(incoming, dict):
            settings.update(incoming)
        send({"type": "ready", "version": "0.1.0"})
        items = []
        send({"type": "command", "method": "storage.get", "key": "items", "id": "boot"})
    elif kind == "event" and message.get("name") == "storage.value":
        stored = message.get("value")
        if isinstance(stored, list):
            items = stored
        elif not items:
            items = [{"id": "1", "title": "Try pi-rune plugins", "done": False}]
        render()
    elif kind == "event" and message.get("name") in ("palette.action", "shortcut"):
        render()
    elif kind == "event" and message.get("name") == "file.open":
        send({
            "type": "render",
            "panel": message.get("key"),
            "tree": {
                "type": "col",
                "gap": 8,
                "children": [
                    {"type": "text", "text": str(message.get("name") or "file"), "tone": "text"},
                    {"type": "code", "text": str(message.get("content") or "")},
                ],
            },
        })
    elif kind == "event" and message.get("name") == "settings.changed":
        values = message.get("values") or {}
        if isinstance(values, dict):
            settings.update(values)
        render()
    elif kind == "event" and message.get("name") == "panel.action":
        action = message.get("action")
        values = message.get("values") or {}
        if action == "add" and str(values.get("new", "")).strip():
            items.append({"id": str(len(items) + 1), "title": str(values["new"]).strip(), "done": False})
            send({"type": "command", "method": "notify", "title": "Todo", "body": "Added task", "kind": "info"})
        elif action == "toggle":
            target = message.get("selected") or values.get("selected")
            for item in items:
                if item["id"] == target or item["title"] == target:
                    item["done"] = not item["done"]
        send({"type": "command", "method": "storage.set", "key": "items", "value": items})
        render()
    elif kind == "shutdown":
        break
