"""Resolve a spoken target ("the search field", "the second result") to a point.

Order, cheapest first:
1. the accessibility tree from the client (zero model cost, a few ms);
2. a grounding model on the newest frame (configurable: Gemini computer use,
   any vision model through a provider spec, or a local MLX/LM Studio server
   through `openai-compatible:` / `lmstudio:`).

The live model never sends raw coordinates it is unsure of: it names the
target and this module finds it.
"""

from __future__ import annotations

import asyncio
import re
import time
from dataclasses import dataclass
from difflib import SequenceMatcher
from typing import Any, Awaitable, Callable

from ..commands import POINTER, Command, parse_line
from ..elements import ElementStore, ElementTable
from ..providers.base import Message
from ..types import Frame

TEXT_ROLES = {"AXTextField", "AXTextArea", "AXSearchField", "AXComboBox", "field", "combobox"}
BUTTON_ROLES = {
    "AXButton",
    "AXMenuButton",
    "AXPopUpButton",
    "AXLink",
    "AXCheckBox",
    "AXRadioButton",
    "AXTab",
    "AXMenuItem",
    "button",
    "link",
    "checkbox",
    "radio",
    "tab",
    "menuitem",
}
ROLE_WORDS: dict[str, set[str]] = {
    "field": TEXT_ROLES,
    "box": TEXT_ROLES,
    "input": TEXT_ROLES,
    "textbox": TEXT_ROLES,
    "searchbox": TEXT_ROLES,
    "bar": TEXT_ROLES,
    "button": BUTTON_ROLES,
    "link": {"AXLink", "link"},
    "checkbox": {"AXCheckBox", "checkbox"},
    "tab": {"AXTab", "AXRadioButton", "tab", "radio"},
    "menu": {"AXMenuItem", "AXMenuButton", "AXPopUpButton", "AXMenuBarItem", "menuitem"},
    "listitem": {"listitem", "cell", "row", "AXRow", "AXCell", "AXListItem"},
    "file": {"listitem", "cell", "row", "AXRow", "AXCell", "AXListItem"},
    "pdf": {"listitem", "cell", "row", "AXRow", "AXCell", "AXListItem"},
    "document": {"listitem", "cell", "row", "AXRow", "AXCell", "AXListItem"},
    "folder": {"listitem", "cell", "row", "treeitem", "AXRow", "AXCell"},
    "sidebar": {"treeitem", "AXOutlineRow"},
    "navigation": {"treeitem", "AXOutlineRow"},
    "nav": {"treeitem", "AXOutlineRow"},
    "tree": {"treeitem", "AXOutlineRow"},
}
ORDINALS = {
    "first": 1,
    "1st": 1,
    "second": 2,
    "2nd": 2,
    "third": 3,
    "3rd": 3,
    "fourth": 4,
    "4th": 4,
    "fifth": 5,
    "5th": 5,
    "sixth": 6,
    "6th": 6,
    "seventh": 7,
    "eighth": 8,
    "ninth": 9,
    "tenth": 10,
    "last": -1,
}
STOP = {
    "the",
    "a",
    "an",
    "on",
    "in",
    "of",
    "to",
    "at",
    "for",
    "please",
    "that",
    "this",
    "it",
    "one",
    "item",
    "element",
    "named",
    "called",
    "labeled",
    "with",
    "list",
    "page",
    "screen",
    "window",
    "click",
    "open",
    "press",
    "tap",
}
INTERACTIVE = (
    TEXT_ROLES
    | BUTTON_ROLES
    | {"AXCell", "AXRow", "AXListItem", "AXOutlineRow", "AXMenuBarItem", "AXDisclosureTriangle", "AXImage", "AXStaticText"}
    | {"listitem", "treeitem", "row", "cell"}
)

_SIDEBAR_WORDS = ("navigation", "nav pane", "sidebar", "tree")
_MAIN_PANE_WORDS = ("items view", "content", "main view", "file list", "documents")
_TASKBAR_WORDS = ("taskbar", "running applications", "shell_tray")
_FILE_QUERY_HINTS = {"pdf", "file", "files", "doc", "docx", "xlsx", "png", "jpg", "jpeg", "zip", "item", "download", "downloads", "document", "documents", "row", "result"}
_SIDEBAR_QUERY_HINTS = {"sidebar", "navigation", "nav", "tree"}
_CHROME_TITLES = {"minimize", "maximize", "close", "restore", "minimize window", "maximize window", "close window", "system"}


def _draw_calibration_grid(img):
    """Overlay a lightweight 0-1000 calibration ruler grid (200/400/600/800) so vision models read exact X Y."""
    from PIL import Image, ImageDraw

    w, h = img.size
    overlay = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    draw = ImageDraw.Draw(overlay)
    for norm in (200, 400, 600, 800):
        gx = round(norm * w / 1000)
        gy = round(norm * h / 1000)
        draw.line([(gx, 0), (gx, h)], fill=(245, 158, 11, 70), width=1)
        draw.line([(0, gy), (w, gy)], fill=(245, 158, 11, 70), width=1)
        label = str(norm)
        draw.rectangle([(gx + 2, 2), (gx + 26, 14)], fill=(8, 10, 14, 175))
        draw.text((gx + 4, 2), label, fill=(253, 224, 71, 235))
        draw.rectangle([(2, gy + 2), (26, gy + 14)], fill=(8, 10, 14, 175))
        draw.text((4, gy + 2), label, fill=(253, 224, 71, 235))
    return Image.alpha_composite(img.convert("RGBA"), overlay).convert("RGB")


def is_sidebar_element(c: dict) -> bool:
    role = str(c.get("role") or "").lower()
    if role in {"treeitem", "axoutlinerow"}:
        return True
    label = f"{c.get('label') or ''} {c.get('id') or ''}".lower()
    return any(k in label for k in _SIDEBAR_WORDS)


def is_taskbar_element(c: dict) -> bool:
    label = f"{c.get('label') or ''} {c.get('id') or ''}".lower()
    return any(k in label for k in _TASKBAR_WORDS)


def is_main_content_element(c: dict) -> bool:
    role = str(c.get("role") or "").lower()
    if is_sidebar_element(c):
        return False
    label = f"{c.get('label') or ''} {c.get('id') or ''}".lower()
    if any(k in label for k in _MAIN_PANE_WORDS):
        return True
    return role in {"listitem", "cell", "axlistitem"}


def filter_by_region(candidates: list[dict], region: str = "all") -> list[dict]:
    reg = (region or "all").strip().lower()
    if reg == "main":
        filtered = [c for c in candidates if not is_sidebar_element(c) and str(c.get("role") or "").lower() != "window"]
        return filtered or [c for c in candidates if str(c.get("role") or "").lower() != "window"]
    if reg == "sidebar":
        return [c for c in candidates if is_sidebar_element(c)]
    if reg == "taskbar":
        tb = [c for c in candidates if is_taskbar_element(c)]
        return tb or [c for c in candidates if str(c.get("role") or "").lower() != "window"]
    return candidates


def words(text: str) -> list[str]:
    out = []
    for w in re.findall(r"[a-z0-9]+", text.lower()):
        out.append(w[:-1] if len(w) > 3 and w.endswith("s") and not w.endswith("ss") else w)
    return out


_PHONETIC_SUBS = (
    ("ee", "i"),
    ("oo", "u"),
    ("ph", "f"),
    ("chh", "ch"),
    ("sh", "s"),
    ("bh", "b"),
    ("dh", "d"),
    ("th", "t"),
    ("kh", "k"),
    ("gh", "g"),
    ("v", "w"),
    ("q", "k"),
    ("z", "j"),
)


def phonetic_norm(word: str) -> str:
    """Normalize common Hindi/Hinglish/Indian-English spelling variants for reliable name matching."""
    w = re.sub(r"[^a-z0-9]", "", (word or "").lower())
    if not w:
        return ""
    for src, dst in _PHONETIC_SUBS:
        w = w.replace(src, dst)
    w = re.sub(r"(.)\1+", r"\1", w)
    return w


def phonetic_token_score(q_tok: str, cand_tokens: set[str], cand_phon: set[str] | None = None) -> float:
    """Score one query token against candidate tokens (`1.0` exact, `0.95` phonetic, `0.85+` fuzzy)."""
    if not q_tok or not cand_tokens:
        return 0.0
    if q_tok in cand_tokens:
        return 1.0
    if any(x.startswith(q_tok) or q_tok.startswith(x) for x in cand_tokens if len(x) > 2):
        return 0.96
    qp = phonetic_norm(q_tok)
    if not qp:
        return 0.0
    phon_pool = cand_phon if cand_phon is not None else {phonetic_norm(x) for x in cand_tokens if x}
    if qp in phon_pool:
        return 0.95
    if any(p and (p.startswith(qp) or qp.startswith(p)) for p in phon_pool if len(qp) >= 3 and len(p) >= 3):
        return 0.88
    best = 0.0
    if len(qp) >= 4:
        for p in phon_pool:
            if len(p) >= 4:
                ratio = SequenceMatcher(None, qp, p).ratio()
                if ratio >= 0.80 and ratio > best:
                    best = ratio
    return best


def phonetic_phrase_score(query: str, text: str) -> float:
    """Match a spoken query or Indian name against a line of UIA/OCR text (0.0..=1.0)."""
    q_low = " ".join((query or "").lower().split())
    t_low = " ".join((text or "").lower().split())
    if not q_low or not t_low:
        return 0.0
    if q_low in t_low:
        return 1.0
    q_toks = [t for t in words(query) if t not in STOP] or words(query)
    t_toks = set(words(text))
    if not q_toks or not t_toks:
        return 0.0
    t_phon = {phonetic_norm(x) for x in t_toks if x}
    scores = [phonetic_token_score(qt, t_toks, t_phon) for qt in q_toks]
    avg = sum(scores) / len(scores)
    covered = sum(1 for sc in scores if sc >= 0.78)
    if covered == 0:
        return 0.0
    return min(1.0, (covered / len(q_toks)) * 0.5 + avg * 0.5)


@dataclass
class Found:
    x: int
    y: int
    label: str
    via: str  # "ax" | "grounder:<name>"
    ms: float
    score: float = 1.0
    role: str = ""

    def as_dict(self) -> dict[str, Any]:
        return {"x": self.x, "y": self.y, "label": self.label, "via": self.via, "ms": round(self.ms, 1)}


def candidate_text(c: dict) -> str:
    return " ".join(str(c.get(k) or "") for k in ("title", "label", "placeholder", "id", "value"))


def describe(c: dict) -> str:
    name = next((c[k] for k in ("title", "label", "placeholder", "id") if c.get(k)), "")
    return f"{c.get('role', '')} '{name}'".strip()


def score_candidate(
    target_words: list[str],
    roles: set[str] | None,
    c: dict,
    *,
    wants_main: bool = False,
    wants_sidebar: bool = False,
) -> float:
    cw = set(words(candidate_text(c)))
    if not target_words:
        s = 0.6 if roles else 0.0
    else:
        cw_phon = {phonetic_norm(x) for x in cw if x}
        hit = sum(phonetic_token_score(w, cw, cw_phon) for w in target_words)
        s = hit / len(target_words)
    role = c.get("role", "")
    if roles:
        s = s + 0.3 if role in roles else s * 0.5
    if wants_main and not wants_sidebar:
        if is_sidebar_element(c):
            s *= 0.25
        elif is_main_content_element(c):
            s = min(s + 0.15, 1.0)
    elif wants_sidebar and is_sidebar_element(c):
        s = min(s + 0.2, 1.0)
    if role == "AXStaticText":
        s *= 0.8
    elif role not in INTERACTIVE:
        s *= 0.6
    if c.get("w", 1) <= 0 or c.get("h", 1) <= 0:
        s = 0.0
    return min(s, 1.0)


def match_ax(
    target: str,
    candidates: list[dict],
    threshold: float = 0.5,
    *,
    region: str = "all",
) -> tuple[dict, float] | None:
    """Best AX candidate for a description, with ordinals ("second result") and pane awareness."""
    toks = words(target)
    reg = (region or "all").strip().lower()
    explicit_chrome = any(t in {"close", "minimize", "maximize", "restore", "system"} for t in toks)
    pool = filter_by_region(candidates, reg)
    if not explicit_chrome:
        pool = [c for c in pool if str(c.get("title") or "").strip().lower() not in _CHROME_TITLES]
    ordinal = next((ORDINALS[t] for t in toks if t in ORDINALS), None)
    wants_sidebar = reg == "sidebar" or any(t in _SIDEBAR_QUERY_HINTS for t in toks)
    wants_main = reg == "main" or (
        not wants_sidebar and (any(t in _FILE_QUERY_HINTS for t in toks) or ".pdf" in target.lower())
    )
    roles: set[str] | None = None
    for t in toks:
        if t in ROLE_WORDS:
            roles = (roles or set()) | ROLE_WORDS[t]
    content = [t for t in toks if t not in STOP and t not in ORDINALS and t not in ROLE_WORDS]
    if not content and ordinal is None:
        content = [t for t in toks if t not in STOP]
    scored = [
        (score_candidate(content, roles, c, wants_main=wants_main, wants_sidebar=wants_sidebar), c) for c in pool
    ]
    scored = [(s, c) for s, c in scored if s > 0]
    if not scored:
        return None
    best = max(s for s, _ in scored)
    if best < threshold:
        return None
    if ordinal is None:
        # Equal matches: what sits in an open menu, popover, sheet or dialog
        # wins (it is on top; the one behind may be covered), then main content over sidebar chrome, then higher.
        s, c = max(
            scored,
            key=lambda sc: (
                sc[0],
                bool(sc[1].get("layer")),
                is_main_content_element(sc[1]) and not wants_sidebar,
                -sc[1].get("y", 0),
            ),
        )
        return c, s
    # Ordinals: among good matches, prefer main-pane `listitem`s over left-nav `treeitem`s
    # when both match so "first 4 PDFs" never picks sidebar entries.
    group = [(s, c) for s, c in scored if s >= best - 0.15]
    if not wants_sidebar and any(str(c.get("role") or "").lower() == "listitem" for _, c in group):
        group = [(s, c) for s, c in group if not is_sidebar_element(c)]
    counts: dict[str, int] = {}
    for _, c in group:
        counts[c.get("role", "")] = counts.get(c.get("role", ""), 0) + 1
    role = max(
        counts,
        key=lambda r: (r == "listitem", counts[r], r in INTERACTIVE and r not in {"AXStaticText", "text"}),
    )
    group = sorted(
        (c for _, c in group if c.get("role", "") == role), key=lambda c: (round(c.get("y", 0) / 8), c.get("x", 0))
    )
    if not group:
        return None
    i = len(group) - 1 if ordinal == -1 else ordinal - 1
    if i < 0 or i >= len(group):
        return None
    return group[i], best


class ProviderGrounder:
    """Ask a vision model for one `click X Y` line on the newest frame.

    Works with `gemini-computer-use:<model>` (native computer-use actions on
    a 0-999 grid, mapped back to frame pixels by the adapter), any provider
    that takes images, and local servers (MLX via `mlx_vlm.server` or LM
    Studio) through `openai-compatible:` / `lmstudio:` specs.
    """

    def __init__(self, spec: str, config):
        from ..providers import get_provider

        self.spec = spec
        self.provider = get_provider(spec, config)
        self.name = spec
        self.calls = 0
        self.input_tokens = 0
        self.output_tokens = 0

    async def _locate_in_frame(
        self,
        target: str,
        frame: Frame,
        region: str = "all",
        *,
        use_ruler: bool = False,
    ) -> tuple[int, int] | None:
        from ..commands import GRID, NORM1000, coordinate_space, grid_to_frame

        grid = coordinate_space(self.provider) == NORM1000  # e.g. Gemini models point on a 0-1000 grid
        units = (
            f"on a 0-{GRID} grid (X horizontal left-to-right 0-{GRID}, Y vertical top-to-bottom 0-{GRID})"
            if grid
            else f"in screenshot pixels (the screenshot is {frame.width}x{frame.height})"
        )
        reg = (region or "all").strip().lower()
        pane_rule = ""
        if reg == "main" or any(h in target.lower() for h in (".pdf", "pdf", "file", "download", "doc", "row", "item")):
            if not any(s in target.lower() for s in ("sidebar", "navigation", "nav ", "gallery", "home")):
                pane_rule = (
                    "\nCRITICAL: Locate this item inside the MAIN content/file list area, "
                    "NEVER in the left Navigation Pane sidebar (ignore Gallery, Home, OneDrive, Quick Access links)."
                )
        elif reg == "sidebar":
            pane_rule = "\nLocate this item inside the left Navigation Pane sidebar."
        elif reg == "taskbar":
            pane_rule = "\nLocate this item inside the bottom/edge Windows taskbar or dock."
        if use_ruler:
            prompt = (
                f"A 0-{GRID} visual coordinate ruler grid (200/400/600/800 ticks: X across top, Y down left) is overlaid on this 2x zoomed crop.\n"
                f"Locate the EXACT center of: {target}.{pane_rule}\n"
                f'Read X then Y from the ruler and reply with ONLY one line: `click X Y` {units}, or `say "not found"` if absent.'
            )
        else:
            prompt = (
                f"Locate the exact clickable center of: {target}.{pane_rule}\n"
                f'Reply with ONLY one line: `click X Y` {units}, or `say "not found"` if absent.'
            )
        msgs = [
            Message("system", "You are a precision GUI grounding model. Output one `click X Y` command line only, X horizontal then Y vertical, no prose."),
            Message("user", prompt),
        ]
        text = ""
        self.calls += 1
        async for chunk in self.provider.stream(msgs, images=[frame], max_tokens=1024):
            text += chunk
        t = getattr(self.provider, "timing", None)
        self.input_tokens += getattr(t, "input_tokens", 0) or 0
        self.output_tokens += getattr(t, "output_tokens", 0) or 0
        if not re.fullmatch(r"click\s+\d+\s+\d+", text.strip(), re.I):
            return None
        for line in text.strip().splitlines():
            if grid:
                p = parse_line(line, width=GRID + 1, height=GRID + 1)
                p = grid_to_frame(p, frame.width, frame.height) if isinstance(p, Command) else p
            else:
                p = parse_line(line, width=frame.width, height=frame.height)
            if isinstance(p, Command) and p.verb in POINTER and "x" in p.args:
                return int(p.args["x"]), int(p.args["y"])
        return None

    async def locate(self, target: str, frame: Frame, *, region: str = "all") -> tuple[int, int] | None:
        return await self._locate_in_frame(target, frame, region=region)


AxQuery = Callable[[], Awaitable[list[dict] | None]]
AX_POLL_S = 0.25


class Resolver:
    """Tiers: AX fuzzy match (free, ms) -> a choice question over the numbered
    AX table (Decisions API, text only) -> pixel grounder on the frame."""

    def __init__(
        self,
        ax_query: AxQuery | None,
        grounder: ProviderGrounder | None,
        frame: Callable[[], Frame | None],
        chooser=None,
        max_choices: int = 40,
        *,
        elements: ElementStore | None = None,
    ):
        self.ax_query = ax_query
        self.elements = elements
        self.grounder = grounder
        self.frame = frame
        self.chooser = chooser  # a Decider; None disables the choice tier
        self.max_choices = max_choices
        self.stats = {"ax": 0, "ax_choice": 0, "grounder": 0, "miss": 0}

    def _found(self, c: dict, via: str, t0: float, score: float) -> Found:
        return Found(
            int(c["x"] + c["w"] / 2),
            int(c["y"] + c["h"] / 2),
            describe(c),
            via,
            (time.perf_counter() - t0) * 1000,
            score,
            c.get("role", ""),
        )

    async def _choose(self, target: str, cands: list[dict], *, region: str = "all") -> dict | None:
        from ..decide.base import Question

        toks = words(target)
        explicit_chrome = any(t in {"minimize", "maximize", "close", "restore"} for t in toks)
        usable = [
            c
            for c in cands
            if c.get("w", 0) > 0
            and c.get("h", 0) > 0
            and (
                explicit_chrome
                or str(c.get("title") or "").strip().lower() not in _CHROME_TITLES
            )
        ]
        if not usable:
            return None
        wants_sidebar = region == "sidebar" or any(t in _SIDEBAR_QUERY_HINTS for t in toks)
        wants_main = region == "main" or (
            not wants_sidebar and (any(t in _FILE_QUERY_HINTS for t in toks) or ".pdf" in target.lower())
        )
        roles: set[str] | None = None
        for t in toks:
            if t in ROLE_WORDS:
                roles = (roles or set()) | ROLE_WORDS[t]
        content = [t for t in toks if t not in STOP and t not in ORDINALS and t not in ROLE_WORDS]
        # Rank by lexical + role relevance BEFORE slicing to max_choices so top-right
        # titlebar/chrome items never crowd out actual interactive targets lower on screen.
        usable.sort(
            key=lambda c: score_candidate(content, roles, c, wants_main=wants_main, wants_sidebar=wants_sidebar),
            reverse=True,
        )
        usable = usable[: self.max_choices]
        # Reading order, numbered, so "second" and "below X" are answerable.
        usable.sort(key=lambda c: (round(c.get("y", 0) / 8), c.get("x", 0)))
        options = [
            f"{i + 1}. {describe(c)}" + (f" = {c['value'][:40]!r}" if c.get("value") else "")
            for i, c in enumerate(usable)
        ]
        options.append("none of these")
        q = Question(
            name="target",
            kind="choice",
            instructions=f"Elements of the app on screen, in reading order (top to bottom). Which one does the user mean by: {target!r}?",
            options=options,
        )
        try:
            async with asyncio.timeout(6):
                answers = await self.chooser.decide([q])
        except Exception:
            return None
        a = answers[0] if answers else None
        if a is None or not a.choice or a.choice == "none of these":
            return None
        p = (a.probabilities or {}).get(a.choice, a.confidence if a.confidence is not None else 1.0)
        if p is not None and p < 0.72:
            return None
        return usable[options.index(a.choice)] if a.choice in options else None

    async def _wait_for_retry(self, target: str, previous: ElementTable | None, delay: float) -> None:
        """A matching push wakes a fresh AX query; never act on the pushed coordinates."""
        if self.elements is None:
            await asyncio.sleep(delay)
            return
        try:
            async with asyncio.timeout(delay):
                while True:
                    previous = await self.elements.next_table(previous)
                    if match_ax(target, list(previous.elements.values())):
                        return
        except TimeoutError:
            pass  # The table can be truncated or the client may not push one.

    async def find(self, target: str, *, wait_s: float = 0.25, region: str = "all") -> Found | None:
        """AX first (retrying briefly: the element may be about to appear),
        then the grounder."""
        t0 = time.perf_counter()
        deadline = t0 + wait_s
        cands: list[dict] | None = None
        while self.ax_query is not None:
            # A table can arrive while the client is answering ax.query.
            previous = self.elements.latest if self.elements is not None else None
            cands = await self.ax_query()
            if cands is None:  # client cannot answer AX queries
                break
            m = match_ax(target, cands, region=region)
            if m:
                c, s = m
                self.stats["ax"] += 1
                return self._found(c, "ax", t0, s)
            remaining = deadline - time.perf_counter()
            if remaining <= 0:
                break
            await self._wait_for_retry(target, previous, min(AX_POLL_S, remaining))
        filtered = filter_by_region(cands, region) if cands else cands
        if filtered and self.chooser is not None:
            c = await self._choose(target, filtered, region=region)
            if c is not None:
                self.stats["ax_choice"] += 1
                return self._found(c, "ax+choice", t0, 0.8)
        frame = self.frame()
        if self.grounder is not None and frame is not None:
            try:
                async with asyncio.timeout(15):
                    pt = await self.grounder.locate(target, frame, region=region)
            except Exception:
                pt = None
            if pt:
                self.stats["grounder"] += 1
                return Found(
                    pt[0], pt[1], target, f"grounder:{self.grounder.name}", (time.perf_counter() - t0) * 1000, 0.7
                )
        self.stats["miss"] += 1
        return None
