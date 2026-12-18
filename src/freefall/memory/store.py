"""Two-layer deterministic self-learning & mistake-prevention engine.

Layer 1 (`AttemptLog`):
  In-session reflexive failure blocker tracking `(app, window_title, action,
  element_id_or_coords, outcome, user_feedback)`. Physically hard-blocks retrying
  identical failed coordinates/element IDs in the same task/session.

Layer 2 (`MemoryStore`):
  SQLite WAL database (`%APPDATA%/Airfall/memory.db`) storing verified
  `app_playbooks`, `learned_corrections`, and `user_preferences`, with async
  auto-distillation (`gemini-4-hydrogen` + deterministic offline fallback).
"""

from __future__ import annotations

import json
import math
import os
import re
import sqlite3
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any


def default_memory_db_path() -> Path:
    base = os.environ.get("APPDATA") or os.environ.get("LOCALAPPDATA")
    if base:
        d = Path(base) / "Airfall"
    else:
        d = Path.home() / ".airfall"
    d.mkdir(parents=True, exist_ok=True)
    return d / "memory.db"


def _norm_app(app_id: str | None) -> str:
    s = (app_id or "desktop").strip().lower()
    if s.endswith(".exe"):
        s = s[:-4]
    return s or "desktop"


@dataclass
class AttemptEntry:
    ts: float
    app_id: str
    window_title: str
    action: str
    element_id: int | None = None
    coords: tuple[float, float] | None = None
    target_label: str = ""
    outcome: str = "OK"  # OK | NO_CHANGE | WRONG_TARGET | ERROR
    user_feedback: str = ""


class AttemptLog:
    """Layer 1: in-session reflexive failure tracker & hard retry blocker."""

    COORD_BLOCK_RADIUS_PX = 18.0

    def __init__(self) -> None:
        self.entries: list[AttemptEntry] = []
        self.constraints: list[str] = []

    def record(
        self,
        *,
        app_id: str,
        window_title: str = "",
        action: str,
        element_id: int | None = None,
        coords: tuple[float, float] | None = None,
        target_label: str = "",
        outcome: str = "OK",
        user_feedback: str = "",
    ) -> AttemptEntry:
        entry = AttemptEntry(
            ts=time.monotonic(),
            app_id=_norm_app(app_id),
            window_title=(window_title or "")[:120],
            action=action,
            element_id=element_id,
            coords=coords,
            target_label=(target_label or "")[:100],
            outcome=outcome.upper(),
            user_feedback=user_feedback,
        )
        self.entries.append(entry)
        if entry.outcome in {"NO_CHANGE", "WRONG_TARGET"}:
            what = f"element #{element_id}" if element_id is not None else f"coords {coords}"
            note = f"In {entry.app_id}: DO NOT repeat `{action}` on {what}"
            if target_label:
                note += f" ('{target_label}')"
            if user_feedback:
                note += f" — user said: {user_feedback}"
            if note not in self.constraints:
                self.constraints.append(note)
        return entry

    def mark_last_feedback(self, feedback: str, *, app_id: str | None = None) -> AttemptEntry | None:
        """Tag the most recent mutating attempt with a user correction and lock its target."""
        norm = _norm_app(app_id) if app_id else None
        for entry in reversed(self.entries):
            if norm and entry.app_id != norm:
                continue
            if entry.action in {"click", "double_click", "click_element", "type_into_element", "type"}:
                entry.outcome = "WRONG_TARGET"
                entry.user_feedback = feedback.strip()
                what = f"element #{entry.element_id}" if entry.element_id is not None else f"coords {entry.coords}"
                note = f"In {entry.app_id}: NEVER repeat `{entry.action}` on {what}"
                if entry.target_label:
                    note += f" ('{entry.target_label}')"
                note += f" — correction: {entry.user_feedback}"
                if note not in self.constraints:
                    self.constraints.append(note)
                return entry
        return None

    def is_blocked(
        self,
        app_id: str,
        *,
        element_id: int | None = None,
        coords: tuple[float, float] | None = None,
    ) -> str | None:
        """Return a block reason string if identical target already failed/was rejected."""
        norm = _norm_app(app_id)
        for entry in reversed(self.entries):
            if entry.app_id != norm or entry.outcome not in {"NO_CHANGE", "WRONG_TARGET"}:
                continue
            if element_id is not None and entry.element_id == element_id:
                return f"blocked_retry: element #{element_id} failed earlier ({entry.outcome}: {entry.user_feedback or entry.target_label})"
            if coords is not None and entry.coords is not None:
                dist = math.hypot(coords[0] - entry.coords[0], coords[1] - entry.coords[1])
                if dist <= self.COORD_BLOCK_RADIUS_PX:
                    return (
                        f"blocked_retry: coords ({int(coords[0])},{int(coords[1])}) within "
                        f"{int(self.COORD_BLOCK_RADIUS_PX)}px of failed click ({entry.outcome})"
                    )
        return None

    def format_constraints(self, app_id: str | None = None) -> str:
        norm = _norm_app(app_id) if app_id else None
        relevant = [c for c in self.constraints if not norm or f"In {norm}:" in c or "In desktop:" in c]
        if not relevant:
            return ""
        return "ACTIVE MISTAKE CONSTRAINTS (HARD-BLOCKED):\n" + "\n".join(f"- {c}" for c in relevant[-10:])

    def clear(self) -> None:
        self.entries.clear()
        self.constraints.clear()


class MemoryStore:
    """Layer 2: Persistent SQLite cross-session playbooks, learned rules & preferences."""

    def __init__(self, db_path: str | Path | None = None) -> None:
        self.path = Path(db_path) if db_path is not None else default_memory_db_path()
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self._lock = threading.Lock()
        self._conn = sqlite3.connect(str(self.path), check_same_thread=False)
        self._conn.row_factory = sqlite3.Row
        with self._lock:
            self._conn.execute("PRAGMA journal_mode=WAL;")
            self._conn.execute("PRAGMA synchronous=NORMAL;")
            self._conn.executescript(
                """
                CREATE TABLE IF NOT EXISTS app_playbooks (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    app_id TEXT NOT NULL,
                    task_pattern TEXT NOT NULL,
                    verified_steps_json TEXT NOT NULL,
                    uia_selectors_json TEXT NOT NULL,
                    success_count INTEGER NOT NULL DEFAULT 1,
                    pinned INTEGER NOT NULL DEFAULT 0,
                    updated_at REAL NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_playbooks_app ON app_playbooks(app_id);

                CREATE TABLE IF NOT EXISTS learned_corrections (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    app_id TEXT NOT NULL,
                    mistake_signature TEXT NOT NULL,
                    rule_text TEXT NOT NULL,
                    pinned INTEGER NOT NULL DEFAULT 0,
                    created_at REAL NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_corrections_app ON learned_corrections(app_id);

                CREATE TABLE IF NOT EXISTS user_preferences (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL,
                    updated_at REAL NOT NULL
                );
                """
            )
            self._conn.commit()

    def close(self) -> None:
        with self._lock:
            try:
                self._conn.close()
            except Exception:
                pass

    def record_playbook(
        self,
        *,
        app_id: str,
        task_pattern: str,
        verified_steps: list[dict[str, Any]] | list[str],
        uia_selectors: dict[str, Any] | list[Any] = (),
        pinned: bool = False,
    ) -> int:
        norm = _norm_app(app_id)
        pat = " ".join((task_pattern or "").split())[:160]
        if not pat:
            pat = "general task"
        now = time.time()
        steps_j = json.dumps(list(verified_steps), ensure_ascii=False)
        sel_j = json.dumps(uia_selectors if isinstance(uia_selectors, (dict, list)) else list(uia_selectors), ensure_ascii=False)
        with self._lock:
            row = self._conn.execute(
                "SELECT id, success_count FROM app_playbooks WHERE app_id = ? AND lower(task_pattern) = lower(?)",
                (norm, pat),
            ).fetchone()
            if row is not None:
                pid = int(row["id"])
                self._conn.execute(
                    """
                    UPDATE app_playbooks
                    SET verified_steps_json = ?, uia_selectors_json = ?,
                        success_count = ?, pinned = MAX(pinned, ?), updated_at = ?
                    WHERE id = ?
                    """,
                    (steps_j, sel_j, int(row["success_count"]) + 1, int(pinned), now, pid),
                )
                self._conn.commit()
                return pid
            cur = self._conn.execute(
                """
                INSERT INTO app_playbooks(app_id, task_pattern, verified_steps_json, uia_selectors_json, success_count, pinned, updated_at)
                VALUES (?, ?, ?, ?, 1, ?, ?)
                """,
                (norm, pat, steps_j, sel_j, int(pinned), now),
            )
            self._conn.commit()
            return int(cur.lastrowid)

    def record_correction(
        self,
        *,
        app_id: str,
        mistake_signature: str,
        rule_text: str,
        pinned: bool = False,
    ) -> int:
        norm = _norm_app(app_id)
        sig = " ".join((mistake_signature or "").split())[:160]
        rule = " ".join((rule_text or "").split())[:300]
        if not sig or not rule:
            return 0
        now = time.time()
        with self._lock:
            row = self._conn.execute(
                "SELECT id FROM learned_corrections WHERE app_id = ? AND lower(mistake_signature) = lower(?)",
                (norm, sig),
            ).fetchone()
            if row is not None:
                cid = int(row["id"])
                self._conn.execute(
                    "UPDATE learned_corrections SET rule_text = ?, pinned = MAX(pinned, ?), created_at = ? WHERE id = ?",
                    (rule, int(pinned), now, cid),
                )
                self._conn.commit()
                return cid
            cur = self._conn.execute(
                """
                INSERT INTO learned_corrections(app_id, mistake_signature, rule_text, pinned, created_at)
                VALUES (?, ?, ?, ?, ?)
                """,
                (norm, sig, rule, int(pinned), now),
            )
            self._conn.commit()
            return int(cur.lastrowid)

    def set_pref(self, key: str, value: str) -> None:
        now = time.time()
        with self._lock:
            self._conn.execute(
                """
                INSERT INTO user_preferences(key, value, updated_at) VALUES (?, ?, ?)
                ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at
                """,
                (key, str(value), now),
            )
            self._conn.commit()

    def get_pref(self, key: str, default: str | None = None) -> str | None:
        with self._lock:
            row = self._conn.execute("SELECT value FROM user_preferences WHERE key = ?", (key,)).fetchone()
            return str(row["value"]) if row is not None else default

    def recall_for_app(self, app_id: str, goal_hint: str = "", limit: int = 6) -> dict[str, Any]:
        norm = _norm_app(app_id)
        with self._lock:
            playbooks = [
                {
                    "id": int(r["id"]),
                    "app_id": r["app_id"],
                    "task_pattern": r["task_pattern"],
                    "steps": json.loads(r["verified_steps_json"]),
                    "selectors": json.loads(r["uia_selectors_json"]),
                    "success_count": int(r["success_count"]),
                    "pinned": bool(r["pinned"]),
                }
                for r in self._conn.execute(
                    """
                    SELECT * FROM app_playbooks
                    WHERE app_id = ? OR app_id = 'desktop'
                    ORDER BY (app_id = ?) DESC, pinned DESC, success_count DESC, updated_at DESC
                    LIMIT ?
                    """,
                    (norm, norm, limit),
                ).fetchall()
            ]
            corrections = [
                {
                    "id": int(r["id"]),
                    "app_id": r["app_id"],
                    "mistake_signature": r["mistake_signature"],
                    "rule_text": r["rule_text"],
                    "pinned": bool(r["pinned"]),
                }
                for r in self._conn.execute(
                    """
                    SELECT * FROM learned_corrections
                    WHERE app_id = ? OR app_id = 'desktop'
                    ORDER BY (app_id = ?) DESC, pinned DESC, created_at DESC
                    LIMIT ?
                    """,
                    (norm, norm, limit * 2),
                ).fetchall()
            ]
        return {"app_id": norm, "playbooks": playbooks, "corrections": corrections}

    def format_recall_prompt(self, app_id: str, goal_hint: str = "") -> str:
        data = self.recall_for_app(app_id, goal_hint)
        lines: list[str] = []
        if data["corrections"]:
            lines.append(f"LEARNED RULES FOR {data['app_id'].upper()} (STRICTLY FOLLOW):")
            for c in data["corrections"]:
                lines.append(f"- [Rule] {c['rule_text']}")
        if data["playbooks"]:
            lines.append(f"VERIFIED WORKFLOW PLAYBOOKS FOR {data['app_id'].upper()}:")
            for p in data["playbooks"][:4]:
                step_preview = " -> ".join(
                    (s if isinstance(s, str) else f"{s.get('action', '')}({s.get('target', '')})") for s in p["steps"][:5]
                )
                lines.append(f"- {p['task_pattern']} (x{p['success_count']}): {step_preview}")
        return "\n".join(lines)

    def list_all(self) -> dict[str, Any]:
        with self._lock:
            playbooks = [
                {
                    "id": int(r["id"]),
                    "app_id": r["app_id"],
                    "task_pattern": r["task_pattern"],
                    "steps": json.loads(r["verified_steps_json"]),
                    "selectors": json.loads(r["uia_selectors_json"]),
                    "success_count": int(r["success_count"]),
                    "pinned": bool(r["pinned"]),
                    "updated_at": float(r["updated_at"]),
                }
                for r in self._conn.execute(
                    "SELECT * FROM app_playbooks ORDER BY pinned DESC, updated_at DESC LIMIT 80"
                ).fetchall()
            ]
            corrections = [
                {
                    "id": int(r["id"]),
                    "app_id": r["app_id"],
                    "mistake_signature": r["mistake_signature"],
                    "rule_text": r["rule_text"],
                    "pinned": bool(r["pinned"]),
                    "created_at": float(r["created_at"]),
                }
                for r in self._conn.execute(
                    "SELECT * FROM learned_corrections ORDER BY pinned DESC, created_at DESC LIMIT 80"
                ).fetchall()
            ]
        return {"playbooks": playbooks, "corrections": corrections}

    def pin_item(self, kind: str, item_id: int, pinned: bool) -> bool:
        table = "app_playbooks" if kind == "playbook" else "learned_corrections"
        with self._lock:
            cur = self._conn.execute(f"UPDATE {table} SET pinned = ? WHERE id = ?", (int(pinned), int(item_id)))
            self._conn.commit()
            return cur.rowcount > 0

    def update_item(self, kind: str, item_id: int, text: str) -> bool:
        clean = " ".join((text or "").split())[:300]
        if not clean:
            return False
        now = time.time()
        with self._lock:
            if kind == "playbook":
                cur = self._conn.execute(
                    "UPDATE app_playbooks SET task_pattern = ?, updated_at = ? WHERE id = ?",
                    (clean[:160], now, int(item_id)),
                )
            else:
                cur = self._conn.execute(
                    "UPDATE learned_corrections SET rule_text = ? WHERE id = ?",
                    (clean, int(item_id)),
                )
            self._conn.commit()
            return cur.rowcount > 0

    def delete_item(self, kind: str, item_id: int) -> bool:
        table = "app_playbooks" if kind == "playbook" else "learned_corrections"
        with self._lock:
            cur = self._conn.execute(f"DELETE FROM {table} WHERE id = ?", (int(item_id),))
            self._conn.commit()
            return cur.rowcount > 0

    def clear_all(self) -> None:
        with self._lock:
            self._conn.execute("DELETE FROM app_playbooks")
            self._conn.execute("DELETE FROM learned_corrections")
            self._conn.commit()

    async def distill_outcome(
        self,
        *,
        app_id: str,
        goal: str,
        attempts: list[AttemptEntry],
        succeeded: bool,
        correction_text: str = "",
        provider=None,
    ) -> None:
        """Distill a completed multi-step workflow or mistake correction into SQLite memory."""
        norm = _norm_app(app_id)
        if correction_text.strip():
            failed = [a for a in attempts if a.outcome in {"WRONG_TARGET", "NO_CHANGE"}]
            last = failed[-1] if failed else (attempts[-1] if attempts else None)
            sig = f"{last.action}:{last.target_label or last.element_id or 'unknown'}" if last else goal[:60]
            rule = f"When doing '{goal[:60]}' in {norm}: avoid {last.target_label or sig}; {correction_text.strip()}"
            if provider is not None:
                try:
                    from ..providers.base import Message

                    prompt = (
                        f"App: {norm}\nGoal: {goal}\nFailed action: {sig}\nUser correction: {correction_text}\n"
                        "Write ONE concise actionable imperative rule starting with 'NEVER' or 'ALWAYS' (max 24 words)."
                    )
                    chunks = []
                    async for tok in provider.stream([Message("user", prompt)], max_tokens=128):
                        chunks.append(tok)
                    cand = " ".join("".join(chunks).split())
                    if len(cand) >= 8:
                        rule = cand[:280]
                except Exception:
                    pass
            self.record_correction(app_id=norm, mistake_signature=sig, rule_text=rule)
            return

        if succeeded and attempts:
            good = [a for a in attempts if a.outcome == "OK"]
            if not good:
                return
            steps = [
                {
                    "action": a.action,
                    "target": a.target_label,
                    "element_id": a.element_id,
                }
                for a in good[:20]
            ]
            selectors = {a.target_label: a.action for a in good if a.target_label}
            pattern = re.sub(r"\s+", " ", goal).strip()[:120]
            self.record_playbook(
                app_id=norm,
                task_pattern=pattern,
                verified_steps=steps,
                uia_selectors=selectors,
            )
