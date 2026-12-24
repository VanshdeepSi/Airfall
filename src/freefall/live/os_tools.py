"""Tier 1 deterministic Windows OS helpers (`filesystem_find` + fast-path voice/text routing).

Runs locally in milliseconds with zero LLM round-trips and zero visual hunting:
- `filesystem_find(query, folder_hint)`: fast `os.scandir`/`pathlib` search across Downloads,
  Desktop, Documents, Pictures, Videos, Music, or any explicit directory.
- `parse_fast_volume_command(text)`: handles `"set volume to 35%"`, `"mute"`, `"unmute"`,
  `"volume up/down"` locally without clicking the taskbar speaker icon.
"""

from __future__ import annotations

import os
import re
from pathlib import Path
from typing import Any

_FOLDER_ALIASES: dict[str, tuple[str, ...]] = {
    "downloads": ("Downloads",),
    "download": ("Downloads",),
    "desktop": ("Desktop",),
    "documents": ("Documents",),
    "docs": ("Documents",),
    "pictures": ("Pictures", "OneDrive/Pictures"),
    "photos": ("Pictures", "OneDrive/Pictures"),
    "images": ("Pictures", "Downloads"),
    "videos": ("Videos",),
    "music": ("Music",),
    "home": ("",),
}

_EXT_HINTS = {
    "image": {".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif", ".heic", ".svg"},
    "photo": {".png", ".jpg", ".jpeg", ".webp", ".heic"},
    "picture": {".png", ".jpg", ".jpeg", ".webp", ".bmp"},
    "screenshot": {".png", ".jpg", ".jpeg"},
    "pdf": {".pdf"},
    "doc": {".doc", ".docx", ".pdf", ".txt", ".md"},
    "document": {".doc", ".docx", ".pdf", ".txt", ".md"},
    "excel": {".xlsx", ".xls", ".csv"},
    "spreadsheet": {".xlsx", ".xls", ".csv"},
    "ppt": {".pptx", ".ppt"},
    "presentation": {".pptx", ".ppt"},
    "video": {".mp4", ".mkv", ".mov", ".webm", ".avi"},
    "audio": {".mp3", ".wav", ".m4a", ".flac", ".ogg"},
}

_SKIP_DIRS = frozenset({".git", "node_modules", "__pycache__", ".venv", "venv", "$recycle.bin", "appdata"})


def _candidate_roots(folder_hint: str = "") -> list[Path]:
    home = Path.home()
    hint = (folder_hint or "").strip().strip('"')
    if hint:
        p = Path(hint)
        if p.is_absolute() and p.is_dir():
            return [p]
        low = hint.lower()
        for key, rels in _FOLDER_ALIASES.items():
            if key in low:
                found = [home / r if r else home for r in rels if (home / r if r else home).is_dir()]
                if found:
                    return found
        direct = home / hint
        if direct.is_dir():
            return [direct]
    defaults = ("Downloads", "Desktop", "Documents", "Pictures", "Videos", "Music")
    return [home / d for d in defaults if (home / d).is_dir()]


def filesystem_find(
    query: str = "",
    folder_hint: str = "",
    *,
    limit: int = 12,
    max_depth: int = 3,
    max_entries_scanned: int = 4000,
) -> dict[str, Any]:
    """Search user folders programmatically and return ranked absolute file paths."""
    clean_q = (query or "").strip()
    roots = _candidate_roots(folder_hint)
    q_low = clean_q.lower()
    tokens = [t for t in re.findall(r"[a-z0-9._-]+", q_low) if t not in {"the", "a", "an", "my", "in", "from", "find", "latest", "file"}]

    wanted_exts: set[str] = set()
    for t in list(tokens):
        if t.startswith(".") and len(t) <= 6:
            wanted_exts.add(t)
        elif t in _EXT_HINTS:
            wanted_exts.update(_EXT_HINTS[t])

    matches: list[tuple[float, float, Path, int]] = []
    scanned = 0
    for root in roots:
        stack: list[tuple[Path, int]] = [(root, 0)]
        while stack and scanned < max_entries_scanned:
            cur_dir, depth = stack.pop()
            try:
                with os.scandir(cur_dir) as it:
                    for entry in it:
                        scanned += 1
                        if scanned > max_entries_scanned:
                            break
                        name = entry.name
                        if name.startswith(".") or name.lower() in _SKIP_DIRS:
                            continue
                        try:
                            if entry.is_dir(follow_symlinks=False):
                                if depth < max_depth:
                                    stack.append((Path(entry.path), depth + 1))
                                continue
                            if not entry.is_file(follow_symlinks=False):
                                continue
                            st = entry.stat(follow_symlinks=False)
                        except OSError:
                            continue
                        p = Path(entry.path)
                        name_l = name.lower()
                        ext_l = p.suffix.lower()
                        score = 0.0
                        if q_low and name_l == q_low:
                            score += 100.0
                        elif q_low and q_low in name_l:
                            score += 50.0
                        if wanted_exts and ext_l in wanted_exts:
                            score += 20.0
                        for tok in tokens:
                            if tok in name_l and tok not in _EXT_HINTS:
                                score += 15.0
                        if not tokens and not wanted_exts:
                            score += 1.0
                        if score > 0:
                            matches.append((score, st.st_mtime, p, st.st_size))
            except OSError:
                continue

    matches.sort(key=lambda item: (-item[0], -item[1]))
    cap = max(1, min(int(limit or 12), 40))
    results = [
        {
            "path": str(p),
            "name": p.name,
            "folder": str(p.parent),
            "size_bytes": sz,
            "mtime": round(mt, 1),
            "score": round(sc, 1),
        }
        for sc, mt, p, sz in matches[:cap]
    ]
    return {
        "ok": True,
        "found": len(results) > 0,
        "count": len(results),
        "scanned": scanned,
        "roots": [str(r) for r in roots],
        "files": results,
    }


_VOL_SET_RE = re.compile(
    r"^(?:(?:hey|ok|please)\s+)?(?:airfall\s+)?(?:set|change|put|make|adjust)?\s*(?:the\s+|system\s+|master\s+)?volume\s*(?:to|at|=)?\s*(\d{1,3})\s*(?:%|percent)?[.!?]*$",
    re.I,
)
_VOL_MUTE_RE = re.compile(r"^(?:(?:hey|ok|please)\s+)?(?:airfall\s+)?(?:mute|silence)(?:\s+(?:audio|sound|volume|pc|system))?[.!?]*$", re.I)
_VOL_UNMUTE_RE = re.compile(r"^(?:(?:hey|ok|please)\s+)?(?:airfall\s+)?unmute(?:\s+(?:audio|sound|volume|pc|system))?[.!?]*$", re.I)
_VOL_DELTA_RE = re.compile(
    r"^(?:(?:hey|ok|please)\s+)?(?:airfall\s+)?(?:(?:turn|volume)\s+)?(up|down|louder|quieter|increase|decrease)(?:\s+(?:the\s+)?volume)?(?:\s+by\s+(\d{1,2})\s*%?)?[.!?]*$",
    re.I,
)


def parse_fast_volume_command(text: str) -> dict[str, Any] | None:
    """Parse unambiguous system volume requests for zero-LLM Tier 1 dispatch."""
    s = " ".join((text or "").split()).strip()
    if not s:
        return None
    if m := _VOL_SET_RE.match(s):
        lvl = max(0, min(100, int(m.group(1))))
        return {"level": float(lvl)}
    if _VOL_MUTE_RE.match(s):
        return {"mute": True}
    if _VOL_UNMUTE_RE.match(s):
        return {"mute": False}
    if m := _VOL_DELTA_RE.match(s):
        word = m.group(1).lower()
        # Only match bare "up"/"down" when "volume" was actually present.
        if word in {"up", "down"} and "volume" not in s.lower():
            return None
        step = float(m.group(2)) if m.group(2) else 10.0
        sign = 1.0 if word in {"up", "louder", "increase"} else -1.0
        return {"delta": sign * step}
    return None
