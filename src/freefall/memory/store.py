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


_STOPWORDS = frozenset(
    {
        "the", "a", "an", "to", "in", "on", "of", "for", "with", "at", "by", "from",
        "and", "or", "is", "are", "be", "it", "this", "that", "please", "can", "you",
        "me", "my", "do", "does", "just", "now", "then", "into", "onto", "up", "down",
    }
)

_COMMON_UNIVERSAL_HOTKEYS = frozenset(
    {
        "ctrl+c", "ctrl+v", "ctrl+x", "ctrl+z", "ctrl+y", "ctrl+a",
        "return", "enter", "escape", "esc", "backspace", "tab", "space",
    }
)


def normalize_intent_signature(text: str) -> str:
    """Normalize a goal/intent string into a compact deterministic token signature."""
    raw = (text or "").strip().lower()
    if not raw:
        return ""
    tokens = re.findall(r"[a-z0-9]+", raw)
    filtered: list[str] = []
    seen: set[str] = set()
    for tok in tokens:
        if len(tok) < 2 and not tok.isdigit():
            continue
        if tok in _STOPWORDS or tok in seen:
            continue
        seen.add(tok)
        filtered.append(tok)
        if len(filtered) >= 6:
            break
    return " ".join(sorted(filtered))


def normalize_hotkey(hotkey: str | list[str] | tuple[str, ...] | None) -> str:
    if not hotkey:
        return ""
    if isinstance(hotkey, str):
        parts = [p.strip().lower() for p in re.split(r"[+\s]+", hotkey) if p.strip()]
    else:
        parts = [str(p).strip().lower() for p in hotkey if str(p).strip()]
    aliases = {"control": "ctrl", "command": "cmd", "enter": "return", "esc": "escape"}
    normed = [aliases.get(p, p) for p in parts]
    mods = sorted(p for p in normed if p in {"ctrl", "alt", "shift", "win", "meta", "cmd"})
    rest = [p for p in normed if p not in {"ctrl", "alt", "shift", "win", "meta", "cmd"}]
    return "+".join(mods + rest)


def _intents_match(rule_sig: str, active_intent: str) -> bool:
    """Strict intent scoping (Guardrail #2): prevent cross-task over-blocking."""
    rs = normalize_intent_signature(rule_sig)
    ai = normalize_intent_signature(active_intent)
    if not rs or not ai:
        return False
    if rs == ai or rs in ai or ai in rs:
        return True
    rt = set(rs.split())
    at = set(ai.split())
    if not rt or not at:
        return False
    overlap = len(rt & at)
    return overlap >= 1 and (overlap / min(len(rt), len(at))) >= 0.5


def _slugify(name: str) -> str:
    s = re.sub(r"[^a-z0-9]+", "-", (name or "skill").strip().lower()).strip("-")
    return s[:64] or "skill"


@dataclass
class FirewallDecision:
    blocked: bool
    rule_id: int | None = None
    reason: str = ""
    correct_strategy: dict[str, Any] | None = None
    user_note: str = ""


@dataclass
class AttemptEntry:
    ts: float
    app_id: str
    window_title: str
    action: str
    element_id: int | None = None
    coords: tuple[float, float] | None = None
    target_label: str = ""
    outcome: str = "OK"  # OK | NO_CHANGE | WRONG_TARGET | REJECTED | ERROR
    user_feedback: str = ""
    uia_id: str = ""
    uia_name: str = ""
    control_type: str = ""
    rel_coords: tuple[float, float] | None = None
    window_class: str = ""
    intent_signature: str = ""
    hotkey: str = ""


class AttemptLog:
    """Layer 1: in-session reflexive failure tracker & hard retry blocker."""

    COORD_BLOCK_RADIUS_PX = 18.0

    def __init__(self) -> None:
        self.entries: list[AttemptEntry] = []
        self.constraints: list[str] = []
        self.pending_rejection: AttemptEntry | None = None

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
        uia_id: str = "",
        uia_name: str = "",
        control_type: str = "",
        rel_coords: tuple[float, float] | None = None,
        window_class: str = "",
        intent_signature: str = "",
        hotkey: str = "",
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
            uia_id=(uia_id or "")[:120],
            uia_name=(uia_name or "")[:160],
            control_type=(control_type or "")[:60],
            rel_coords=rel_coords,
            window_class=(window_class or "")[:120],
            intent_signature=normalize_intent_signature(intent_signature),
            hotkey=normalize_hotkey(hotkey),
        )
        self.entries.append(entry)
        if entry.outcome in {"NO_CHANGE", "UNVERIFIED", "WRONG_TARGET", "REJECTED"}:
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
            if entry.action in {
                "click", "double_click", "right_click", "click_element",
                "click_text", "type_into_element", "type", "hotkey", "scroll",
            }:
                entry.outcome = "REJECTED"
                entry.user_feedback = feedback.strip()
                self.pending_rejection = entry
                what = f"element #{entry.element_id}" if entry.element_id is not None else f"coords {entry.coords}"
                note = f"In {entry.app_id}: NEVER repeat `{entry.action}` on {what}"
                if entry.target_label:
                    note += f" ('{entry.target_label}')"
                note += f" — correction: {entry.user_feedback}"
                if note not in self.constraints:
                    self.constraints.append(note)
                return entry
        return None

    def mark_last_rejected(self, feedback: str, *, app_id: str | None = None) -> AttemptEntry | None:
        """Alias that explicitly records the last mutating step as REJECTED for pairing."""
        return self.mark_last_feedback(feedback, app_id=app_id)

    def consume_pending_rejection(self) -> AttemptEntry | None:
        entry = self.pending_rejection
        self.pending_rejection = None
        return entry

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
            if entry.app_id != norm or entry.outcome not in {"NO_CHANGE", "UNVERIFIED", "WRONG_TARGET", "REJECTED"}:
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
        self.pending_rejection = None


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

                CREATE TABLE IF NOT EXISTS reference_guides (
                    name TEXT PRIMARY KEY,
                    body TEXT NOT NULL,
                    saved_at REAL NOT NULL
                );

                CREATE TABLE IF NOT EXISTS user_preferences (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL,
                    updated_at REAL NOT NULL
                );

                CREATE TABLE IF NOT EXISTS mistake_rules (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    app_process TEXT NOT NULL,
                    window_class TEXT NOT NULL DEFAULT '',
                    intent_signature TEXT NOT NULL DEFAULT '',
                    blocked_uia_id TEXT NOT NULL DEFAULT '',
                    blocked_uia_name TEXT NOT NULL DEFAULT '',
                    blocked_control_type TEXT NOT NULL DEFAULT '',
                    blocked_rel_x REAL,
                    blocked_rel_y REAL,
                    blocked_hotkey TEXT NOT NULL DEFAULT '',
                    correct_strategy_json TEXT NOT NULL DEFAULT '',
                    user_note TEXT NOT NULL DEFAULT '',
                    hit_count INTEGER NOT NULL DEFAULT 0,
                    created_at REAL NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_mistake_rules_app ON mistake_rules(app_process);

                CREATE TABLE IF NOT EXISTS learned_skills (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    name TEXT NOT NULL,
                    trigger_phrases_json TEXT NOT NULL DEFAULT '[]',
                    app_process TEXT NOT NULL DEFAULT 'desktop',
                    steps_json TEXT NOT NULL DEFAULT '[]',
                    verified_runs INTEGER NOT NULL DEFAULT 0,
                    created_at REAL NOT NULL,
                    updated_at REAL NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_learned_skills_app ON learned_skills(app_process);
                """
            )
            from ..live.skill_compiler import migrate
            migrate(self._conn)
            cur_ver_row = self._conn.execute(
                "SELECT value FROM user_preferences WHERE key = '_schema_version'"
            ).fetchone()
            cur_ver = int(cur_ver_row["value"]) if cur_ver_row and str(cur_ver_row["value"]).isdigit() else 1
            if cur_ver < 2:
                self._prune_poisoned_locked()
                self._conn.execute(
                    "INSERT INTO user_preferences(key, value, updated_at) VALUES ('_schema_version', '2', ?) "
                    "ON CONFLICT(key) DO UPDATE SET value='2', updated_at=excluded.updated_at",
                    (time.time(),),
                )
            self._conn.commit()

    def _prune_poisoned_locked(self) -> dict[str, int]:
        """Remove poisoned self-referencing Airfall HUD clicks or broken empty skills."""
        removed_skills = 0
        rows = self._conn.execute("SELECT id, name, steps_json, verified_runs FROM learned_skills").fetchall()
        for r in rows:
            try:
                steps = json.loads(r["steps_json"])
            except Exception:
                steps = []
            if not isinstance(steps, list) or not steps:
                self._conn.execute("DELETE FROM learned_skills WHERE id = ?", (r["id"],))
                removed_skills += 1
                continue
            all_self_ui = all(
                isinstance(st, dict)
                and (
                    str(st.get("window_class") or "") == "AirfallFloatingPillWnd"
                    or (
                        str(st.get("process") or "").lower().startswith("msedgewebview2")
                        and str(st.get("parent_name") or "").lower() == "airfall"
                    )
                )
                for st in steps
            )
            if all_self_ui and int(r["verified_runs"] or 0) == 0:
                self._conn.execute("DELETE FROM learned_skills WHERE id = ?", (r["id"],))
                removed_skills += 1
        return {"removed_skills": removed_skills}

    def prune_poisoned_entries(self) -> dict[str, int]:
        with self._lock:
            stats = self._prune_poisoned_locked()
            self._conn.commit()
            return stats

    @staticmethod
    def _sanitize_skill_steps(steps: list[dict[str, Any]]) -> list[dict[str, Any]]:
        """Drop raw coordinates from reusable steps whenever a semantic UIA selector exists,
        and drop self-referential clicks on Airfall's own floating HUD."""
        clean: list[dict[str, Any]] = []
        for st in steps:
            if not isinstance(st, dict):
                continue
            if str(st.get("window_class") or "") == "AirfallFloatingPillWnd":
                continue
            if (
                str(st.get("process") or "").lower().startswith("msedgewebview2")
                and str(st.get("parent_name") or "").lower() == "airfall"
            ):
                continue
            row = dict(st)
            has_semantic = bool(str(row.get("automation_id") or "").strip() or str(row.get("name") or "").strip())
            if has_semantic:
                for coord_k in ("x", "y", "abs_x", "abs_y"):
                    row.pop(coord_k, None)
            clean.append(row)
        return clean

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
        return {
            "playbooks": playbooks,
            "corrections": corrections,
            "mistake_rules": self.list_mistake_rules(),
            "skills": self.list_learned_skills(),
        }

    # ------------------------------------------------- Mistake Firewall Rules
    def record_mistake_rule(
        self,
        *,
        app_process: str,
        window_class: str = "",
        intent_signature: str = "",
        blocked_uia_id: str = "",
        blocked_uia_name: str = "",
        blocked_control_type: str = "",
        blocked_rel_x: float | None = None,
        blocked_rel_y: float | None = None,
        blocked_hotkey: str = "",
        correct_strategy: dict[str, Any] | None = None,
        user_note: str = "",
    ) -> int:
        norm_app = _norm_app(app_process)
        sig = normalize_intent_signature(intent_signature)
        uid = (blocked_uia_id or "").strip()[:160]
        uname = (blocked_uia_name or "").strip()[:200]
        uct = (blocked_control_type or "").strip()[:80]
        uhk = normalize_hotkey(blocked_hotkey)
        note = " ".join((user_note or "").split())[:300]
        strat_j = json.dumps(correct_strategy, ensure_ascii=False) if correct_strategy else ""
        now = time.time()

        with self._lock:
            row = self._conn.execute(
                """
                SELECT id FROM mistake_rules
                WHERE app_process = ?
                  AND intent_signature = ?
                  AND lower(blocked_uia_id) = lower(?)
                  AND lower(blocked_uia_name) = lower(?)
                  AND blocked_hotkey = ?
                  AND (
                    (blocked_rel_x IS NULL AND ? IS NULL)
                    OR (blocked_rel_x IS NOT NULL AND ? IS NOT NULL
                        AND ABS(blocked_rel_x - ?) < 0.015 AND ABS(blocked_rel_y - ?) < 0.015)
                  )
                LIMIT 1
                """,
                (
                    norm_app,
                    sig,
                    uid,
                    uname,
                    uhk,
                    blocked_rel_x,
                    blocked_rel_x,
                    blocked_rel_x if blocked_rel_x is not None else 0.0,
                    blocked_rel_y if blocked_rel_y is not None else 0.0,
                ),
            ).fetchone()
            if row is not None:
                rid = int(row["id"])
                self._conn.execute(
                    """
                    UPDATE mistake_rules
                    SET window_class = COALESCE(NULLIF(?, ''), window_class),
                        blocked_control_type = COALESCE(NULLIF(?, ''), blocked_control_type),
                        correct_strategy_json = COALESCE(NULLIF(?, ''), correct_strategy_json),
                        user_note = COALESCE(NULLIF(?, ''), user_note),
                        created_at = ?
                    WHERE id = ?
                    """,
                    (window_class, uct, strat_j, note, now, rid),
                )
                self._conn.commit()
                return rid
            cur = self._conn.execute(
                """
                INSERT INTO mistake_rules(
                    app_process, window_class, intent_signature,
                    blocked_uia_id, blocked_uia_name, blocked_control_type,
                    blocked_rel_x, blocked_rel_y, blocked_hotkey,
                    correct_strategy_json, user_note, hit_count, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?)
                """,
                (
                    norm_app,
                    (window_class or "")[:120],
                    sig,
                    uid,
                    uname,
                    uct,
                    blocked_rel_x,
                    blocked_rel_y,
                    uhk,
                    strat_j,
                    note,
                    now,
                ),
            )
            self._conn.commit()
            return int(cur.lastrowid)

    def _row_to_mistake_rule(self, r: sqlite3.Row) -> dict[str, Any]:
        strat = None
        raw_s = r["correct_strategy_json"]
        if raw_s:
            try:
                strat = json.loads(raw_s)
            except Exception:
                strat = None
        return {
            "id": int(r["id"]),
            "app_process": r["app_process"],
            "window_class": r["window_class"],
            "intent_signature": r["intent_signature"],
            "blocked_uia_id": r["blocked_uia_id"],
            "blocked_uia_name": r["blocked_uia_name"],
            "blocked_control_type": r["blocked_control_type"],
            "blocked_rel_x": r["blocked_rel_x"],
            "blocked_rel_y": r["blocked_rel_y"],
            "blocked_hotkey": r["blocked_hotkey"],
            "correct_strategy": strat,
            "user_note": r["user_note"],
            "hit_count": int(r["hit_count"]),
            "created_at": float(r["created_at"]),
        }

    def list_mistake_rules(self, app_process: str | None = None) -> list[dict[str, Any]]:
        with self._lock:
            if app_process is not None:
                norm = _norm_app(app_process)
                rows = self._conn.execute(
                    "SELECT * FROM mistake_rules WHERE app_process = ? ORDER BY created_at DESC LIMIT 120",
                    (norm,),
                ).fetchall()
            else:
                rows = self._conn.execute(
                    "SELECT * FROM mistake_rules ORDER BY hit_count DESC, created_at DESC LIMIT 120"
                ).fetchall()
        return [self._row_to_mistake_rule(r) for r in rows]

    def increment_mistake_hit(self, rule_id: int) -> None:
        with self._lock:
            self._conn.execute(
                "UPDATE mistake_rules SET hit_count = hit_count + 1 WHERE id = ?",
                (int(rule_id),),
            )
            self._conn.commit()

    def update_mistake_rule(
        self,
        rule_id: int,
        *,
        user_note: str | None = None,
        correct_strategy: dict[str, Any] | None = None,
    ) -> bool:
        sets: list[str] = []
        params: list[Any] = []
        if user_note is not None:
            sets.append("user_note = ?")
            params.append(" ".join(user_note.split())[:300])
        if correct_strategy is not None:
            sets.append("correct_strategy_json = ?")
            params.append(json.dumps(correct_strategy, ensure_ascii=False))
        if not sets:
            return False
        params.append(int(rule_id))
        with self._lock:
            cur = self._conn.execute(
                f"UPDATE mistake_rules SET {', '.join(sets)} WHERE id = ?",
                tuple(params),
            )
            self._conn.commit()
            return cur.rowcount > 0

    def delete_mistake_rule(self, rule_id: int) -> bool:
        with self._lock:
            cur = self._conn.execute("DELETE FROM mistake_rules WHERE id = ?", (int(rule_id),))
            self._conn.commit()
            return cur.rowcount > 0

    # --------------------------------------------------------- Learned Skills
    def save_learned_skill(
        self,
        *,
        name: str,
        app_process: str,
        steps: list[dict[str, Any]],
        trigger_phrases: list[str] | None = None,
    ) -> int:
        sanitized = self._sanitize_skill_steps(list(steps))
        if not sanitized:
            raise ValueError("refused to save empty or self-referential Airfall HUD skill")
        clean_name = " ".join((name or "").split())[:120] or "Unnamed Skill"
        norm_app = _norm_app(app_process)
        triggers = [
            " ".join(str(t).split())[:160]
            for t in (trigger_phrases or [clean_name])
            if str(t).strip()
        ]
        if clean_name not in triggers:
            triggers.insert(0, clean_name)
        steps_j = json.dumps(sanitized, ensure_ascii=False)
        triggers_j = json.dumps(triggers, ensure_ascii=False)
        now = time.time()
        with self._lock:
            row = self._conn.execute(
                "SELECT id FROM learned_skills WHERE lower(name) = lower(?) AND app_process = ?",
                (clean_name, norm_app),
            ).fetchone()
            if row is not None:
                sid = int(row["id"])
                self._conn.execute(
                    """
                    UPDATE learned_skills
                    SET trigger_phrases_json = ?, steps_json = ?, updated_at = ?
                    WHERE id = ?
                    """,
                    (triggers_j, steps_j, now, sid),
                )
                self._compile(sid, sanitized)
                self._conn.commit()
                return sid
            cur = self._conn.execute(
                """
                INSERT INTO learned_skills(name, trigger_phrases_json, app_process, steps_json, verified_runs, created_at, updated_at)
                VALUES (?, ?, ?, ?, 0, ?, ?)
                """,
                (clean_name, triggers_j, norm_app, steps_j, now, now),
            )
            self._compile(cur.lastrowid, sanitized)
            self._conn.commit()
            return int(cur.lastrowid)

    def _compile(self, sid, steps):
        from ..live.skill_compiler import persist
        persist(self._conn, sid, steps)

    def compiled_success(self, skill, steps, healed):
        with self._lock, self._conn:
            if healed:
                cur = self._conn.execute(
                    "UPDATE learned_skills SET steps_json=?,last_healed_at=?,verified_runs=verified_runs+1,"
                    " updated_at=? WHERE id=? AND updated_at=?",
                    (json.dumps(steps), time.time(), time.time(), skill["id"], skill["updated_at"]))
                if cur.rowcount:
                    self._compile(skill["id"], steps)
            else:
                self._conn.execute(
                    "UPDATE learned_skills SET zero_token_runs=zero_token_runs+1,verified_runs=verified_runs+1 "
                    "WHERE id=? AND updated_at=?", (skill["id"], skill["updated_at"]))

    def _row_to_skill(self, r: sqlite3.Row) -> dict[str, Any]:
        try:
            triggers = json.loads(r["trigger_phrases_json"])
        except Exception:
            triggers = []
        try:
            steps = json.loads(r["steps_json"])
        except Exception:
            steps = []
        return {
            "id": int(r["id"]),
            "name": r["name"],
            "compiled_ir_json": r["compiled_ir_json"],
            "compile_version": r["compile_version"],
            "zero_token_runs": r["zero_token_runs"],
            "last_healed_at": r["last_healed_at"],
            "trigger_phrases": triggers if isinstance(triggers, list) else [],
            "app_process": r["app_process"],
            "steps": steps if isinstance(steps, list) else [],
            "verified_runs": int(r["verified_runs"]),
            "created_at": float(r["created_at"]),
            "updated_at": float(r["updated_at"]),
        }

    def get_learned_skill(self, skill_id_or_name: int | str) -> dict[str, Any] | None:
        with self._lock:
            if isinstance(skill_id_or_name, int) or (
                isinstance(skill_id_or_name, str) and skill_id_or_name.strip().isdigit()
            ):
                row = self._conn.execute(
                    "SELECT * FROM learned_skills WHERE id = ?",
                    (int(skill_id_or_name),),
                ).fetchone()
            else:
                needle = " ".join(str(skill_id_or_name).split()).strip()
                row = self._conn.execute(
                    "SELECT * FROM learned_skills WHERE lower(name) = lower(?) ORDER BY updated_at DESC LIMIT 1",
                    (needle,),
                ).fetchone()
        return self._row_to_skill(row) if row is not None else None

    def list_learned_skills(self, app_process: str | None = None) -> list[dict[str, Any]]:
        with self._lock:
            if app_process is not None:
                norm = _norm_app(app_process)
                rows = self._conn.execute(
                    "SELECT * FROM learned_skills WHERE app_process = ? OR app_process = 'desktop' ORDER BY (app_process = ?) DESC, verified_runs DESC, updated_at DESC LIMIT 100",
                    (norm, norm),
                ).fetchall()
            else:
                rows = self._conn.execute(
                    "SELECT * FROM learned_skills ORDER BY verified_runs DESC, updated_at DESC LIMIT 100"
                ).fetchall()
        return [self._row_to_skill(r) for r in rows]

    def match_learned_skill(self, app_process: str, goal: str) -> dict[str, Any] | None:
        goal_sig = normalize_intent_signature(goal)
        if not goal_sig:
            return None
        goal_tokens = set(goal_sig.split())
        goal_lower = " ".join((goal or "").lower().split())
        skills = self.list_learned_skills(app_process)
        best: tuple[float, dict[str, Any]] | None = None
        for sk in skills:
            candidates = [sk["name"], *(sk.get("trigger_phrases") or [])]
            for phrase in candidates:
                p_low = " ".join(str(phrase).lower().split())
                if not p_low:
                    continue
                if p_low == goal_lower or (len(p_low) >= 4 and p_low in goal_lower):
                    score = 1.0
                else:
                    p_tokens = set(normalize_intent_signature(p_low).split())
                    if not p_tokens:
                        continue
                    overlap = len(goal_tokens & p_tokens)
                    if overlap == 0:
                        continue
                    score = overlap / max(1, len(p_tokens))
                    if score < 0.66:
                        continue
                if sk["app_process"] == _norm_app(app_process):
                    score += 0.1
                if best is None or score > best[0]:
                    best = (score, sk)
        return best[1] if best is not None else None

    def update_learned_skill_steps(
        self,
        skill_id: int,
        steps: list[dict[str, Any]],
        *,
        increment_runs: bool = False,
    ) -> bool:
        now = time.time()
        steps_j = json.dumps(list(steps), ensure_ascii=False)
        with self._lock:
            if increment_runs:
                cur = self._conn.execute(
                    "UPDATE learned_skills SET steps_json = ?, verified_runs = verified_runs + 1, updated_at = ? WHERE id = ?",
                    (steps_j, now, int(skill_id)),
                )
            else:
                cur = self._conn.execute(
                    "UPDATE learned_skills SET steps_json = ?, updated_at = ? WHERE id = ?",
                    (steps_j, now, int(skill_id)),
                )
            self._compile(skill_id, steps)
            self._conn.commit()
            return cur.rowcount > 0

    def increment_skill_runs(self, skill_id: int) -> bool:
        now = time.time()
        with self._lock:
            cur = self._conn.execute(
                "UPDATE learned_skills SET verified_runs = verified_runs + 1, updated_at = ? WHERE id = ?",
                (now, int(skill_id)),
            )
            self._conn.commit()
            return cur.rowcount > 0

    def delete_learned_skill(self, skill_id: int) -> bool:
        with self._lock:
            cur = self._conn.execute("DELETE FROM learned_skills WHERE id = ?", (int(skill_id),))
            self._conn.commit()
            return cur.rowcount > 0

    def export_skill_airfall(self, skill_id: int) -> dict[str, Any]:
        skill = self.get_learned_skill(skill_id)
        if skill is None:
            raise KeyError(f"skill #{skill_id} not found")
        payload = {
            "format": "airfall-skill",
            "version": 1,
            "skill": {
                "name": skill["name"],
                "trigger_phrases": skill["trigger_phrases"],
                "app_process": skill["app_process"],
                "steps": skill["steps"],
                "verified_runs": skill["verified_runs"],
            },
        }
        return {
            "filename": f"{_slugify(skill['name'])}.airfall",
            "json": json.dumps(payload, indent=2, ensure_ascii=False),
            "skill": skill,
        }

    def import_skill_airfall(self, raw_json: str) -> dict[str, Any]:
        data = json.loads(raw_json)
        if not isinstance(data, dict) or data.get("format") != "airfall-skill":
            raise ValueError("Invalid .airfall skill file: expected format='airfall-skill'")
        skill = data.get("skill")
        if not isinstance(skill, dict):
            raise ValueError("Invalid .airfall skill file: missing 'skill' object")
        name = str(skill.get("name") or "").strip()
        steps = skill.get("steps")
        if not name or not isinstance(steps, list) or not steps:
            raise ValueError("Invalid .airfall skill file: 'name' and non-empty 'steps' required")
        from ..live.skill_compiler import compile_steps
        compile_steps(steps)
        triggers = skill.get("trigger_phrases")
        if not isinstance(triggers, list):
            triggers = [name]
        app_process = str(skill.get("app_process") or "desktop")
        sid = self.save_learned_skill(
            name=name,
            app_process=app_process,
            steps=[s for s in steps if isinstance(s, dict)],
            trigger_phrases=[str(t) for t in triggers if str(t).strip()],
        )
        saved = self.get_learned_skill(sid)
        assert saved is not None
        return saved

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
        if kind == "mistake_rule":
            return self.update_mistake_rule(item_id, user_note=clean)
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
        if kind == "mistake_rule":
            return self.delete_mistake_rule(item_id)
        if kind == "skill":
            return self.delete_learned_skill(item_id)
        table = "app_playbooks" if kind == "playbook" else "learned_corrections"
        with self._lock:
            cur = self._conn.execute(f"DELETE FROM {table} WHERE id = ?", (int(item_id),))
            self._conn.commit()
            return cur.rowcount > 0

    def save_guide(self, name: str, body: str) -> bool:
        """Reference text stays outside the agent prompt and executable skill tables."""
        with self._lock, self._conn:
            return self._conn.execute(
                "INSERT OR IGNORE INTO reference_guides VALUES (?, ?, ?)", (name, body, time.time())
            ).rowcount == 1

    def guide(self, name: str) -> str | None:
        with self._lock:
            row = self._conn.execute("SELECT body FROM reference_guides WHERE name=?", (name,)).fetchone()
            return row[0] if row else None

    def guide_names(self) -> list[str]:
        with self._lock:
            return [r[0] for r in self._conn.execute("SELECT name FROM reference_guides ORDER BY saved_at DESC")]

    def forget_guide(self, name: str) -> bool:
        with self._lock, self._conn:
            return self._conn.execute("DELETE FROM reference_guides WHERE name=?", (name,)).rowcount == 1

    def clear_all(self) -> None:
        with self._lock:
            self._conn.execute("DELETE FROM reference_guides")
            self._conn.execute("DELETE FROM app_playbooks")
            self._conn.execute("DELETE FROM learned_corrections")
            self._conn.execute("DELETE FROM mistake_rules")
            self._conn.execute("DELETE FROM learned_skills")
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


class MistakeFirewall:
    """Deterministic code-level pre-execution gate backed by `mistake_rules`."""

    REL_PX_TOLERANCE = 28.0
    REL_NORM_TOLERANCE = 0.028

    def __init__(self, store: MemoryStore) -> None:
        self.store = store

    def check(
        self,
        app_process: str,
        active_intent: str,
        proposed_target: dict[str, Any],
        *,
        window_rect: tuple[int, int, int, int] | list[int] | None = None,
    ) -> FirewallDecision:
        norm_app = _norm_app(app_process)
        # Guardrail #2: require a non-empty active intent so rules never over-block unrelated tasks.
        if not normalize_intent_signature(active_intent):
            return FirewallDecision(blocked=False)

        rules = self.store.list_mistake_rules(norm_app)
        if not rules:
            return FirewallDecision(blocked=False)

        p_uia_id = str(proposed_target.get("uia_id") or "").strip().lower()
        p_uia_name = str(proposed_target.get("uia_name") or "").strip().lower()
        p_ct = str(proposed_target.get("control_type") or "").strip().lower()
        p_hotkey = normalize_hotkey(proposed_target.get("hotkey"))

        rel_x = proposed_target.get("rel_x")
        rel_y = proposed_target.get("rel_y")
        wx = wy = ww = wh = 0.0
        if window_rect and len(window_rect) == 4:
            wx, wy, ww, wh = (float(window_rect[0]), float(window_rect[1]), float(window_rect[2]), float(window_rect[3]))
        if (rel_x is None or rel_y is None) and ww > 0 and wh > 0:
            px = proposed_target.get("phys_x")
            py = proposed_target.get("phys_y")
            if px is not None and py is not None:
                rel_x = (float(px) - wx) / ww
                rel_y = (float(py) - wy) / wh

        for rule in rules:
            rule_sig = str(rule.get("intent_signature") or "")
            if not rule_sig or not _intents_match(rule_sig, active_intent):
                continue

            b_id = str(rule.get("blocked_uia_id") or "").strip().lower()
            b_name = str(rule.get("blocked_uia_name") or "").strip().lower()
            b_ct = str(rule.get("blocked_control_type") or "").strip().lower()
            b_hk = normalize_hotkey(rule.get("blocked_hotkey"))
            b_rx = rule.get("blocked_rel_x")
            b_ry = rule.get("blocked_rel_y")

            matched_reason = ""
            if b_hk and p_hotkey and b_hk == p_hotkey:
                # Guardrail #2: common universal shortcuts only blocked when app + intent strictly match (already checked above).
                if p_hotkey in _COMMON_UNIVERSAL_HOTKEYS and not _intents_match(rule_sig, active_intent):
                    continue
                matched_reason = f"blocked hotkey '{b_hk}' for intent '{rule_sig}'"
            elif b_id and p_uia_id and b_id == p_uia_id:
                matched_reason = f"blocked UIA id '{rule['blocked_uia_id']}' for intent '{rule_sig}'"
            elif b_name and p_uia_name and b_name == p_uia_name and (not b_ct or not p_ct or b_ct == p_ct):
                matched_reason = f"blocked UIA name '{rule['blocked_uia_name']}' for intent '{rule_sig}'"
            elif b_rx is not None and b_ry is not None and rel_x is not None and rel_y is not None:
                if ww > 0 and wh > 0:
                    px_dist = math.hypot((float(rel_x) - float(b_rx)) * ww, (float(rel_y) - float(b_ry)) * wh)
                    if px_dist <= self.REL_PX_TOLERANCE:
                        matched_reason = (
                            f"blocked relative position within {px_dist:.0f}px "
                            f"(limit {int(self.REL_PX_TOLERANCE)}px) for intent '{rule_sig}'"
                        )
                else:
                    ndist = math.hypot(float(rel_x) - float(b_rx), float(rel_y) - float(b_ry))
                    if ndist <= self.REL_NORM_TOLERANCE:
                        matched_reason = f"blocked normalized position ({ndist:.3f}) for intent '{rule_sig}'"

            if matched_reason:
                self.store.increment_mistake_hit(int(rule["id"]))
                return FirewallDecision(
                    blocked=True,
                    rule_id=int(rule["id"]),
                    reason=matched_reason,
                    correct_strategy=rule.get("correct_strategy"),
                    user_note=str(rule.get("user_note") or ""),
                )

        return FirewallDecision(blocked=False)

    def record_rule(self, **kwargs: Any) -> int:
        return self.store.record_mistake_rule(**kwargs)

    def list_rules(self, app_process: str | None = None) -> list[dict[str, Any]]:
        return self.store.list_mistake_rules(app_process)

    def update_rule(self, rule_id: int, **kwargs: Any) -> bool:
        return self.store.update_mistake_rule(rule_id, **kwargs)

    def delete_rule(self, rule_id: int) -> bool:
        return self.store.delete_mistake_rule(rule_id)
