"""Per-task undo. Only explicitly enlisted paths and acknowledged native edits are reversible."""

from __future__ import annotations

import asyncio
import hashlib
import json
import os
import re
import shutil
import time
import uuid
from contextvars import ContextVar
from functools import wraps
from pathlib import Path


def desktop():
    from .shell_client import ShellClient

    return ShellClient()


CURRENT = ContextVar("checkpoint", default=None)
LIMIT = 25 * 1024 * 1024
REWIND = re.compile(r"(?:undo last task|rewind(?: (\d{1,3}) steps?)?)[.!]?", re.I)
FILE = re.compile(r'(rename|move|create|overwrite|delete) file "([^"]+)"(?: (?:to|with) "([^"]*)")?', re.I)


def seal(data, decrypt=False):
    if os.name != "nt":
        return data
    import win32crypt

    if decrypt:
        return win32crypt.CryptUnprotectData(data, None, None, None, 1)[1]
    return win32crypt.CryptProtectData(data, "Airfall rewind", None, None, None, 1)


def journals(root):
    if not root.exists():
        return []
    return sorted(
        (
            d
            for d in root.iterdir()
            if re.fullmatch(r"\d+-[a-f0-9]{32}", d.name)
            and not d.is_symlink()
            and not getattr(d, "is_junction", lambda: False)()
            and (d / "record").is_file()
        ),
        reverse=True,
    )


def checked(path, root):
    path = Path(path)
    if (
        not path.is_absolute()
        or path.is_symlink()
        or path.resolve() != path
        or path.is_relative_to(root)
        or any(p.is_symlink() or (hasattr(p, "is_junction") and p.is_junction()) for p in path.parents)
        or (os.name == "nt" and (path.drive.startswith("\\") or ":" in str(path)[2:] or path.is_reserved()))
    ):
        raise ValueError("Only explicit, local, unlinked file paths are supported")
    if path.exists() and (not path.is_file() or path.stat().st_nlink != 1 or path.stat().st_size >= LIMIT):
        raise ValueError("Rewind requires a single regular file under 25 MB")
    return path


def digest(data):
    return hashlib.sha256(data).hexdigest() if data is not None else None


class TransactionCheckpoint:
    def __init__(self, root, label, paths=(), directory=None):
        self.root = Path(root).resolve()
        self.directory = directory or self.root / f"{time.time_ns()}-{uuid.uuid4().hex}"
        self.scope = {str(checked(p, self.root)) for p in paths}
        self.label = str(label)[:90]
        self.log = []
        self.generation = None

    def save(self):
        self.directory.mkdir(parents=True, exist_ok=True, mode=0o700)
        data = {"scope": sorted(self.scope), "label": self.label, "log": self.log}
        tmp = self.directory / "pending"
        tmp.write_bytes(seal(json.dumps(data).encode()))
        os.replace(tmp, self.directory / "record")
        for old in journals(self.root)[20:]:
            shutil.rmtree(old)

    @classmethod
    def load(cls, directory):
        data = json.loads(seal((directory / "record").read_bytes(), True))
        tx = cls(directory.parent, data["label"], directory=directory)
        tx.scope = set(data["scope"])
        tx.log = data["log"]
        return tx

    def path(self, name):
        if str(name) not in self.scope:
            raise ValueError("Not in transaction scope")
        return checked(name, self.root)

    def mutate(self, action, source, target=None, content=b""):
        src = self.path(source)
        dst = self.path(target) if target else src
        if action in ("rename", "move"):
            if src == dst or not src.is_file():
                raise ValueError("Invalid move")
            changes = {src: None, dst: src.read_bytes()}
        elif action == "delete" and src.is_file():
            changes = {src: None}
        elif action in ("create", "overwrite") and (action == "create") != src.exists() and len(content) < LIMIT:
            changes = {src: content}
        else:
            raise ValueError("Unexpected file state")
        files = []
        self.directory.mkdir(parents=True, exist_ok=True, mode=0o700)
        for path, after in changes.items():
            old = path.read_bytes() if path.exists() else None
            backup = uuid.uuid4().hex if old is not None else None
            if backup:
                (self.directory / backup).write_bytes(seal(old))
            files.append(dict(path=str(path), backup=backup, before=digest(old), after=digest(after)))
        self.log.append({"op": action, "files": files})
        self.save()
        if action in ("rename", "move"):
            shutil.move(str(src), str(dst)) if not dst.exists() else os.replace(src, dst)
        elif action == "delete":
            src.unlink()
        else:
            with src.open("xb" if action == "create" else "wb") as f:
                f.write(content)

    def restore_files(self, entries):
        plan = []
        for entry in entries:
            path = self.path(entry["path"])
            current = digest(path.read_bytes()) if path.exists() else None
            if current == entry["before"]:
                continue  # already restored, or interrupted before mutation
            if current != entry["after"]:
                raise ValueError("File changed after Airfall worked on it")
            data = None
            if entry["backup"]:
                if not re.fullmatch(r"[a-f0-9]{32}", entry["backup"]):
                    raise ValueError("Invalid backup reference")
                data = seal((self.directory / entry["backup"]).read_bytes(), True)
                if digest(data) != entry["before"]:
                    raise ValueError("Backup changed")
            plan.append((path, data))
        for path, data in plan:
            if data is not None:
                path.write_bytes(data)
        for path, data in plan:
            if data is None:
                path.unlink()

    def native_change(self, before, after, edit):
        previous = len(self.log)
        a, b = before.get("window"), after.get("window")
        if a and b and a["hwnd"] == b["hwnd"] and a["started"] == b["started"]:
            if a != b:
                self.log.append(dict(op="window", before=a, after=b))
            if edit:
                self.log.append(dict(op="edit", before=a))
        if (
            before.get("clipboard") is not None
            and after.get("clipboard") is not None
            and before["clipboard"] != after["clipboard"]
        ):
            self.log.append(dict(op="clipboard", before=before["clipboard"], after=after["clipboard"]))
        if len(self.log) != previous:
            self.save()

    async def rollback(self, shell, generation, report, steps=None):
        count = 0
        while self.log and (steps is None or steps > count):
            entry = self.log[-1]
            if (await shell.native("status")).get("generation") != generation:
                raise asyncio.CancelledError
            if "files" in entry:
                await asyncio.to_thread(self.restore_files, entry["files"])
            elif not (await shell.native("checkpoint", generation=generation, **entry)).get("ok"):
                raise ValueError("Target changed. Focus the original app to undo its edits.")
            self.log.pop()
            self.save()
            count += 1
            await report("Restored " + entry["op"] + " · " + self.label)
        if not self.log:
            shutil.rmtree(self.directory)
        return count


def history(session):
    root = session.memory_store.path.parent / "rewind"
    result = []
    for d in journals(root):
        try:
            tx = TransactionCheckpoint.load(d)
            if tx.log:
                result.append({"label": tx.label, "steps": len(tx.log)})
        except Exception:
            continue
    return result


def transaction(fn):
    @wraps(fn)
    async def wrapped(owner, *args, **kwargs):
        s = getattr(owner, "s", owner)
        if (
            CURRENT.get()
            or not desktop().available
            or not getattr(s, "owner", True)
            or getattr(s, "mode", "") != "drive"
            or not hasattr(s, "memory_store")
        ):
            return await fn(owner, *args, **kwargs)
        label = next(
            (v.title for v in args if not isinstance(v, str) and isinstance(getattr(v, "title", None), str)), None
        )
        if not label and args:
            label = args[0].get("name") if isinstance(args[0], dict) else getattr(args[0], "name", None)
            if isinstance(args[0], str):
                label = args[0]
        checkpoint = TransactionCheckpoint(s.memory_store.path.parent / "rewind", label or "Drive")
        checkpoint.generation = (await desktop().native("status")).get("generation")
        token = CURRENT.set(checkpoint)
        try:
            return await fn(owner, *args, **kwargs)
        finally:
            CURRENT.reset(token)

    return wrapped


def record_action(fn):
    @wraps(fn)
    async def wrapped(self, *args, **kwargs):
        tx = CURRENT.get()
        if tx is None:
            return await fn(self, *args, **kwargs)
        cmd = args[0] if args else None
        verb = getattr(cmd, "verb", fn.__name__)
        if verb in ("say", "done", "wait", "inspect", "task"):
            return await fn(self, *args, **kwargs)
        line = getattr(cmd, "raw", "").lower()
        edit = verb in ("type", "uia_type", "el_type") or line in ("press ctrl+v", "press ctrl+x", "press backspace")
        clip = edit or verb == "copy" or line == "press ctrl+c"
        shell = desktop()
        before = await shell.native("checkpoint", op="snapshot", clipboard=clip)
        session = getattr(self, "s", None)
        if (session and (session.stopping or session.mode != "drive")) or (
            tx.generation is not None and before.get("generation") != tx.generation
        ):
            raise asyncio.CancelledError
        result = await fn(self, *args, **kwargs)
        if result.get("ok") if isinstance(result, dict) else result.error is None:
            hwnd = (before.get("window") or {}).get("hwnd")
            after = await shell.native("checkpoint", op="snapshot", clipboard=clip, hwnd=hwnd)
            await asyncio.to_thread(tx.native_change, before, after, edit)
        return result

    return wrapped


async def command(session, text, shell):
    async def report(message):
        await session.emit("say", text=message)

    try:
        root = session.memory_store.path.parent / "rewind"
        generation = (await shell.native("status"))["generation"]
        if match := REWIND.fullmatch(text):
            left = int(match[1]) if match[1] else None
            for d in journals(root):
                tx = TransactionCheckpoint.load(d)
                n = await tx.rollback(shell, generation, report, left)
                if left is None and n:
                    return
                if left is not None:
                    left -= n
                    if left <= 0:
                        return
            await report("No more checkpoints")
        elif match := FILE.fullmatch(text):
            op, path, arg = match.groups()
            op = op.lower()
            target = arg if op in ("move", "rename") else None
            if (op in ("move", "rename") and not target) or (op == "overwrite" and arg is None):
                raise ValueError("Specify both paths or the replacement text")
            tx = TransactionCheckpoint(root, op.title() + " " + Path(path).name, [path] + ([target] if target else []))
            cid = "files_" + uuid.uuid4().hex
            if (
                await session.request(
                    cid, "confirm.request", 30, confirm_id=cid, cmd_id="files", summary=text[:500], countdown_s=30
                )
                is not True
            ):
                return
            if (
                session.mode == "drive"
                and session.consent
                and not session.stopping
                and not session.guard_tripped()
                and (await shell.native("status"))["generation"] == generation
            ):
                await asyncio.to_thread(tx.mutate, op, path, target, (arg or "").encode())
                await report(tx.label + " · Rewind available")
    except Exception as e:
        await report(str(e) if isinstance(e, ValueError) else "Rewind paused. Check file access or app focus.")
    finally:
        await session.label("Listening")
