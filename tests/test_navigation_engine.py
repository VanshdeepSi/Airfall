"""Unit tests for the 3-tier Universal Navigation & Precision Scrolling engine."""

from __future__ import annotations

import asyncio
from io import BytesIO
from types import SimpleNamespace
from unittest.mock import AsyncMock

from PIL import Image

from freefall.live.navigation import (
    UniversalNavigator,
    _goto_slide_com_sync,
    parse_navigation_intent,
    pick_best_scroll_pane,
)
from freefall.providers.base import Frame


def _frame(seq: int, color: tuple[int, int, int]) -> Frame:
    buf = BytesIO()
    Image.new("RGB", (640, 360), color).save(buf, "JPEG")
    return Frame(buf.getvalue(), 640, 360, float(seq), seq=seq)


class _FakeRing:
    def __init__(self, frame: Frame) -> None:
        self._frame = frame

    def newest(self) -> Frame:
        return self._frame

    def push_color(self, color: tuple[int, int, int]) -> None:
        self._frame = _frame(self._frame.seq + 1, color)

    async def wait_for(self, pred, timeout: float = 0.55):
        if pred(self._frame):
            return self._frame
        await asyncio.sleep(0)
        return self._frame if pred(self._frame) else None


class _FakeClock:
    def __init__(self) -> None:
        self.t = 0.0

    def now(self) -> float:
        self.t += 0.2
        return self.t


class _FakeShell:
    def __init__(self, *, available: bool = True) -> None:
        self.available = available
        self.select_calls: list[tuple[int, int | None]] = []
        self.scroll_calls: list[dict] = []
        self.type_calls: list[dict] = []
        self.ocr_texts: list[str] = []
        self._ocr_idx = 0

    async def uia_select_item(self, element_id: int, manifest_id: int | None = None):
        self.select_calls.append((element_id, manifest_id))
        return {"ok": True}

    async def uia_scroll(self, *, manifest_id=None, pane_id=None, direction="down", large=True, percent=None):
        self.scroll_calls.append(
            {"manifest_id": manifest_id, "pane_id": pane_id, "direction": direction, "large": large, "percent": percent}
        )
        return {"ok": True, "vertical_scroll_percent": 95.0 if percent is not None else 40.0}

    async def uia_type(self, element_id: int, text: str, **kwargs):
        self.type_calls.append({"id": element_id, "text": text, **kwargs})
        return {"ok": True}

    async def capture_ocr(self):
        if not self.ocr_texts:
            return {"ok": True, "ocr": {"text": ""}}
        txt = self.ocr_texts[min(self._ocr_idx, len(self.ocr_texts) - 1)]
        self._ocr_idx += 1
        return {"ok": True, "ocr": {"text": txt}}


class _FakeAgent:
    def __init__(self, *, manifest: dict | None = None, shell: _FakeShell | None = None, stopping: bool = False):
        self.shell = shell or _FakeShell()
        self.s = SimpleNamespace(ring=_FakeRing(_frame(1, (10, 10, 10))), clock=_FakeClock(), stopping=stopping)
        self._cancel_event = asyncio.Event()
        if stopping:
            self._cancel_event.set()
        self.batches: list[list[str]] = []
        self.pushed = 0
        self.manifest = manifest
        self.grounder3 = SimpleNamespace(fetch_manifest=AsyncMock(side_effect=self._get_manifest))
        self.on_batch = None

    async def _get_manifest(self):
        return self.manifest

    def _frame_dims(self):
        return (640, 360)

    def _decode_rgb(self, fr: Frame):
        return Image.open(BytesIO(fr.jpeg)).convert("RGB")

    def _ocr_fuzzy_match(self, haystack: str, needle: str) -> bool:
        return needle.lower() in haystack.lower()

    async def _run_batch(self, cmds: list[str]):
        self.batches.append(list(cmds))
        if self.on_batch:
            self.on_batch(cmds)
        return {"ok": True}

    async def _push_fresh_frame(self, wait_slot: bool = True):
        self.pushed += 1

    async def _pick_scroll_point(self):
        return (320, 180)

    async def _resolve_point(self, target: str = ""):
        return (320, 180), None

    async def _vision_query(self, frame, prompt, max_tokens=512):
        return "NO: not visible"


def test_parse_navigation_intents():
    i1 = parse_navigation_intent("scroll until 30th slide of PPT")
    assert i1.kind == "slide" and i1.target_index == 30

    i2 = parse_navigation_intent("go to last slide")
    assert i2.kind == "slide" and i2.edge == "last"

    i3 = parse_navigation_intent("next 5 slides")
    assert i3.kind == "slide" and i3.relative_delta == 5

    i4 = parse_navigation_intent("prev 3 slides")
    assert i4.kind == "slide" and i4.relative_delta == -3

    i5 = parse_navigation_intent("jump to page 30")
    assert i5.kind == "page" and i5.target_index == 30

    i6 = parse_navigation_intent("go to line 240")
    assert i6.kind == "line" and i6.target_index == 240

    i7 = parse_navigation_intent("go to cell D50")
    assert i7.kind == "cell" and i7.target_value == "D50"

    i8 = parse_navigation_intent("scroll near the bottom")
    assert i8.kind == "edge" and i8.edge == "bottom"


def test_com_slide_jump_clamping_slideshow_and_coinit():
    events: list[str] = []
    goto_calls: list[int] = []

    class _FakeView:
        def __init__(self, slide_idx: int) -> None:
            self.Slide = SimpleNamespace(SlideIndex=slide_idx)

        def GotoSlide(self, n: int) -> None:
            goto_calls.append(n)

    class _FakeSlide:
        def __init__(self, title: str) -> None:
            self.Shapes = SimpleNamespace(
                HasTitle=True,
                Title=SimpleNamespace(TextFrame=SimpleNamespace(TextRange=SimpleNamespace(Text=title))),
            )

    class _FakePres:
        def __init__(self, count: int) -> None:
            self.Slides = _FakeSlides(count)

    class _FakeSlides:
        def __init__(self, count: int) -> None:
            self.Count = count

        def __call__(self, idx: int):
            return _FakeSlide(f"Title {idx}")

    def _make_app(in_show: bool, total: int, cur: int):
        view = _FakeView(cur)
        show_wins = SimpleNamespace(Count=1 if in_show else 0)
        if in_show:
            show_wins = type("SW", (), {"Count": 1, "__call__": lambda self, i: SimpleNamespace(View=view)})()
        return SimpleNamespace(
            ActivePresentation=_FakePres(total),
            SlideShowWindows=show_wins,
            ActiveWindow=SimpleNamespace(View=view),
        )

    fake_pythoncom = SimpleNamespace(
        CoInitialize=lambda: events.append("init"),
        CoUninitialize=lambda: events.append("uninit"),
    )

    # SlideShow mode + clamping above total (99 -> 42)
    fake_win32 = SimpleNamespace(GetActiveObject=lambda pid: _make_app(True, 42, 5))
    res = _goto_slide_com_sync(99, _win32_mod=fake_win32, _pythoncom_mod=fake_pythoncom)
    assert res is not None and res["ok"] and res["via"] == "powerpoint-com"
    assert res["mode"] == "slideshow" and res["slide"] == 42 and res["total_slides"] == 42
    assert res["title"] == "Title 42"
    assert goto_calls == [42]
    assert events == ["init", "uninit"]

    # Normal/Edit mode + relative delta (5 + 5 -> 10)
    events.clear()
    goto_calls.clear()
    fake_win32_edit = SimpleNamespace(GetActiveObject=lambda pid: _make_app(False, 42, 5))
    res2 = _goto_slide_com_sync(None, relative_delta=5, _win32_mod=fake_win32_edit, _pythoncom_mod=fake_pythoncom)
    assert res2 is not None and res2["mode"] == "edit" and res2["slide"] == 10
    assert goto_calls == [10]
    assert events == ["init", "uninit"]

    # Graceful fallback when COM throws (app closed / unavailable)
    events.clear()

    def _boom(_pid):
        raise RuntimeError("Operation unavailable")

    fake_win32_missing = SimpleNamespace(GetActiveObject=_boom)
    res3 = _goto_slide_com_sync(10, _win32_mod=fake_win32_missing, _pythoncom_mod=fake_pythoncom, _comtypes_mod=object())
    assert res3 is None
    assert events == ["init", "uninit"]


def test_slide_uia_thumbnail_and_delta_fallbacks():
    async def run():
        # 1. Thumbnail SelectItem fallback when COM returns None
        manifest_thumb = {
            "manifest_id": 7,
            "process": "POWERPNT.EXE",
            "title": "Deck.pptx - PowerPoint",
            "elements": [{"id": 301, "role": "listitem", "name": "Slide 30"}],
            "scroll_panes": [],
        }
        agent1 = _FakeAgent(manifest=manifest_thumb)
        nav1 = UniversalNavigator(agent1, com_fn=lambda *a, **k: None)
        res1 = await nav1.navigate_to_target("scroll until 30th slide of PPT")
        assert res1["ok"] and res1["found"] and res1["via"] == "uia-slide-thumbnail"
        assert res1["slide"] == 30
        assert agent1.shell.select_calls == [(301, 7)]

        # 2. Google Slides status-bar delta stepping when no thumbnail exists
        shell2 = _FakeShell()
        shell2.ocr_texts = ["Slide 2 of 10", "Slide 5 of 10"]
        manifest_web = {
            "manifest_id": 8,
            "process": "chrome.exe",
            "title": "Quarterly Review - Google Slides",
            "elements": [{"id": 10, "role": "text", "name": "Slide 2 of 10"}],
            "scroll_panes": [{"id": 50, "name": "Slide Thumbnails", "rect": [10, 100, 200, 600], "vertically_scrollable": True}],
            "virtual_origin_x": 0,
            "virtual_origin_y": 0,
            "virtual_w": 1920,
            "virtual_h": 1080,
        }
        agent2 = _FakeAgent(manifest=manifest_web, shell=shell2)
        down_count = 0

        def _advance_slide(cmds):
            nonlocal down_count
            if cmds == ["press down"]:
                down_count += 1
                manifest_web["elements"][0]["name"] = f"Slide {2 + down_count} of 10"

        agent2.on_batch = _advance_slide
        nav2 = UniversalNavigator(agent2, com_fn=lambda *a, **k: None)
        res2 = await nav2.navigate_to_target("go to slide 5")
        assert res2["ok"] and res2["found"] and res2["via"] == "slide-delta-keys"
        assert res2["slide"] == 5 and res2["steps"] == 3
        down_presses = [b for b in agent2.batches if b == ["press down"]]
        assert len(down_presses) == 3

    asyncio.run(run())


def test_doc_jump_pdf_word_excel_vscode():
    async def run():
        # PDF viewer with UIA Page Edit control
        manifest_pdf = {
            "manifest_id": 11,
            "process": "msedge.exe",
            "title": "Spec.pdf - Microsoft Edge",
            "elements": [{"id": 77, "role": "field", "name": "Page number", "automation_id": "pageInput"}],
        }
        agent_pdf = _FakeAgent(manifest=manifest_pdf)
        nav_pdf = UniversalNavigator(agent_pdf)
        r_pdf = await nav_pdf.navigate_to_target("go to page 30")
        assert r_pdf["ok"] and r_pdf["via"] == "uia-page-edit" and r_pdf["page"] == 30
        assert agent_pdf.shell.type_calls[0]["text"] == "30"

        # Acrobat shortcut fallback (ctrl+shift+n)
        manifest_acro = {"manifest_id": 12, "process": "Acrobat.exe", "title": "Paper.pdf - Adobe Acrobat", "elements": []}
        agent_acro = _FakeAgent(manifest=manifest_acro)
        nav_acro = UniversalNavigator(agent_acro)
        r_acro = await nav_acro.navigate_to_target("page 12")
        assert r_acro["ok"] and r_acro["via"] == "shortcut-ctrl+shift+n"
        assert "press ctrl+shift+n" in agent_acro.batches[0]

        # VS Code line jump (ctrl+g)
        manifest_code = {"manifest_id": 13, "process": "Code.exe", "title": "app.py - Visual Studio Code", "elements": []}
        agent_code = _FakeAgent(manifest=manifest_code)
        nav_code = UniversalNavigator(agent_code)
        r_code = await nav_code.navigate_to_target("line 240")
        assert r_code["ok"] and r_code["via"] == "shortcut-ctrl+g" and r_code["target"] == "240"

        # Excel cell jump (ctrl+g)
        manifest_xl = {"manifest_id": 14, "process": "EXCEL.EXE", "title": "Budget.xlsx - Excel", "elements": []}
        agent_xl = _FakeAgent(manifest=manifest_xl)
        nav_xl = UniversalNavigator(agent_xl)
        r_xl = await nav_xl.navigate_to_target("cell D50")
        assert r_xl["ok"] and r_xl["via"] == "shortcut-ctrl+g" and r_xl["target"] == "D50"

    asyncio.run(run())


def test_pick_best_scroll_pane_avoids_left_sidebar():
    manifest = {
        "virtual_origin_x": 0,
        "scroll_panes": [
            {"id": 1, "name": "Sidebar", "role": "pane", "rect": [0, 80, 220, 900], "vertically_scrollable": True},
            {"id": 2, "name": "Main Document", "role": "document", "rect": [240, 80, 1100, 900], "vertically_scrollable": True},
        ],
    }
    best = pick_best_scroll_pane(manifest)
    assert best is not None and best["id"] == 2
    excluded = pick_best_scroll_pane(manifest, exclude_ids={2})
    assert excluded is not None and excluded["id"] == 1


def test_tier_b_stuck_scroll_recovery_and_ocr_hit():
    async def run():
        shell = _FakeShell()
        # Return OCR match right after recovery PageDown moves the frame:
        # initial check (0) + stagnant wheel step 1 (1) + post-PageDown recovery step 3 (2) -> hit
        shell.ocr_texts = ["intro", "intro", "Target Section Found"]
        manifest = {
            "manifest_id": 21,
            "process": "chrome.exe",
            "title": "Long Feed",
            "elements": [],
            "scroll_panes": [
                {"id": 1, "name": "Outer Shell", "role": "pane", "rect": [0, 80, 1000, 700], "vertically_scrollable": True, "vertical_scroll_percent": 10.0},
                {"id": 2, "name": "Inner Feed", "role": "pane", "rect": [260, 100, 900, 650], "vertically_scrollable": True, "vertical_scroll_percent": 10.0},
            ],
            "virtual_origin_x": 0,
            "virtual_origin_y": 0,
            "virtual_w": 1920,
            "virtual_h": 1080,
        }
        agent = _FakeAgent(manifest=manifest, shell=shell)

        def _on_batch(cmds):
            if any("pagedown" in c for c in cmds):
                agent.s.ring.push_color((200, 200, 200))

        agent.on_batch = _on_batch
        nav = UniversalNavigator(agent)
        res = await nav.navigate_to_target("Target Section Found", use_find=False, max_steps=10)
        assert res["ok"] and res["found"] and res["via"] == "winrt-ocr"
        assert res["recovery_used"] is True
        assert any("press pagedown" in b for b in agent.batches)

    asyncio.run(run())


def test_navigation_instant_cancellation():
    async def run():
        agent = _FakeAgent(stopping=True)
        nav = UniversalNavigator(agent)
        res = await nav.navigate_to_target("scroll until 30th slide of PPT")
        assert res["ok"] is False and res.get("cancelled") is True
        assert agent.batches == []

    asyncio.run(run())
