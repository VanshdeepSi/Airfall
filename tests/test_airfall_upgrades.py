"""Targeted regression tests for Airfall upgrades (autopilot, scheduling, zoom grounding, typing, audio)."""

from __future__ import annotations

import asyncio
from io import BytesIO
from unittest.mock import AsyncMock

from PIL import Image

from freefall.commands import MAX_TYPE_CHARS, parse_line
from freefall.config import Config
from freefall.decide.base import Answer
from freefall.live.agent import LiveAgent
from freefall.live.base import LiveEvent, resample_pcm16
from freefall.live.resolve import ProviderGrounder, Resolver
from freefall.providers.base import Frame
from freefall.safety.gate import SafetyGate
from freefall.server.session import Session


class _CountingDecider:
    def __init__(self):
        self.calls = 0

    async def decide(self, questions, text="", images=()):
        self.calls += 1
        return [Answer(name=q.name, score=4) for q in questions]


class _FakeLiveBackend:
    name = "gemini-live:gemini-4-live"
    model = "gemini-4-live"
    max_fps = 1.0
    audio_rate = 16_000
    prefers_crops = False

    def __init__(self):
        self.tool_results = []
        self.frames = []

    async def connect(self, system, tools):
        pass

    async def send_audio(self, pcm, rate):
        pass

    async def send_frame(self, frame, note=""):
        self.frames.append(frame)
        return True

    async def send_text(self, text):
        pass

    async def send_tool_result(self, call_id, name, result, *, scheduling=None):
        self.tool_results.append((call_id, name, result, scheduling))

    async def events(self):
        if False:
            yield None

    async def close(self):
        pass


def _jpeg_frame(width=1920, height=1080) -> Frame:
    buf = BytesIO()
    Image.new("RGB", (width, height), (20, 30, 40)).save(buf, "JPEG")
    return Frame(buf.getvalue(), width, height, 1.0, seq=1)


def test_autopilot_skips_cloud_risk_calls_but_keeps_hard_denies(monkeypatch):
    import brain_host

    brain_host.as_brain_host(monkeypatch, "windows")
    decider = _CountingDecider()
    gate = SafetyGate(decider, live=True, confirmations=False, platform="windows", autopilot=True)

    v_click = asyncio.run(gate.check(parse_line("click 500 500")))
    v_close = asyncio.run(gate.check(parse_line("press ctrl+w")))
    v_multi = asyncio.run(gate.check(parse_line('type "line 1\\nline 2"')))
    v_deny = asyncio.run(gate.check(parse_line('type "powershell -enc SQBFAFgA"')))

    assert decider.calls == 0
    assert v_click.action == "allow"
    assert v_close.action == "allow"
    assert v_multi.action == "allow"
    assert v_deny.action == "deny"


def test_lookup_tools_never_schedule_silent_and_beacon_does():
    async def run():
        s = Session(Config(provider="fake:scripted", decider="local", grounder=""), ws=AsyncMock())
        s.ring.push(_jpeg_frame(), seq=1)
        backend = _FakeLiveBackend()
        resolver = Resolver(lambda: asyncio.sleep(0, result=[{"role": "button", "title": "Go", "x": 10, "y": 10, "w": 20, "h": 20}]), None, s.ring.newest)
        agent = LiveAgent(s, backend, resolver, None)

        await agent._tool(LiveEvent("tool_call", call_id="c1", name="list_windows", args={}))
        await agent._tool(LiveEvent("tool_call", call_id="c2", name="find_ui_element", args={"query": "Go"}))
        await agent._tool(LiveEvent("tool_call", call_id="c3", name="show_action_beacon", args={"x": 500, "y": 500}))
        return backend.tool_results

    results = asyncio.run(run())
    by_name = {name: sched for _, name, _, sched in results}
    assert by_name["list_windows"] != "SILENT"
    assert by_name["find_ui_element"] != "SILENT"
    assert by_name["show_action_beacon"] == "SILENT"


def test_atomic_type_text_resolves_target_clears_and_submits():
    async def run():
        s = Session(Config(provider="fake:scripted", decider="local", grounder="", autopilot=True, confirmations=False), ws=None)
        s.mode = "dry-run"
        s.ring.push(_jpeg_frame(), seq=1)
        backend = _FakeLiveBackend()
        resolver = Resolver(
            lambda: asyncio.sleep(0, result=[{"role": "field", "title": "Prompt", "x": 400, "y": 900, "w": 300, "h": 40}]),
            None,
            s.ring.newest,
        )
        agent = LiveAgent(s, backend, resolver, None)
        res = await agent.tool_type_text(text="Build Airfall UI", target="Prompt", clear_first=True, press_enter=True)
        return res

    res = asyncio.run(run())
    assert res["ok"] is True
    done = res["done"]
    assert any(line.startswith("click 550 920") for line in done)
    assert any("press ctrl+a" in line for line in done)
    assert any('type "Build Airfall UI"' in line for line in done)
    assert any("press return" in line for line in done)
    assert MAX_TYPE_CHARS >= 2000


def test_provider_grounder_uses_single_pass_native_frame_and_large_token_budget():
    class _FakeProvider:
        coordinate_space = "norm1000"
        timing = None

        def __init__(self):
            self.calls = []

        async def stream(self, msgs, *, images=(), max_tokens=200):
            self.calls.append((max_tokens, images[0].width, images[0].height))
            yield "click 500 500\n"

    grounder = ProviderGrounder.__new__(ProviderGrounder)
    grounder.spec = "gemini:gemini-4-hydrogen"
    grounder.provider = _FakeProvider()
    grounder.name = grounder.spec
    grounder.calls = 0
    grounder.input_tokens = 0
    grounder.output_tokens = 0

    pt = asyncio.run(grounder.locate("Antigravity icon", _jpeg_frame(1920, 1080)))
    assert pt == (960, 540)
    assert grounder.provider.calls[0][0] >= 1024
    assert len(grounder.provider.calls) == 1


def test_anti_aliased_resample_24k_to_16k_length():
    import array, math

    samples = array.array("h", [int(10000 * math.sin(2 * math.pi * 440 * i / 24000)) for i in range(960)])
    out = resample_pcm16(samples.tobytes(), 24000, 16000)
    assert len(out) == 640 * 2


def test_match_ax_prefers_main_list_pdfs_over_navigation_pane():
    from freefall.live.resolve import match_ax

    candidates = [
        {"role": "treeitem", "title": "Home", "label": "in:Navigation Pane", "x": 20, "y": 120, "w": 160, "h": 28},
        {"role": "treeitem", "title": "Gallery", "label": "in:Navigation Pane", "x": 20, "y": 152, "w": 160, "h": 28},
        {"role": "treeitem", "title": "Downloads", "label": "in:Navigation Pane", "x": 20, "y": 184, "w": 160, "h": 28},
        {"role": "listitem", "title": "alpha.pdf", "label": "in:Items View", "x": 280, "y": 120, "w": 420, "h": 34},
        {"role": "listitem", "title": "beta.pdf", "label": "in:Items View", "x": 280, "y": 160, "w": 420, "h": 34},
        {"role": "listitem", "title": "gamma.pdf", "label": "in:Items View", "x": 280, "y": 200, "w": 420, "h": 34},
        {"role": "listitem", "title": "delta.pdf", "label": "in:Items View", "x": 280, "y": 240, "w": 420, "h": 34},
    ]
    for label, expected in [
        ("first pdf", "alpha.pdf"),
        ("second pdf", "beta.pdf"),
        ("third pdf", "gamma.pdf"),
        ("fourth pdf", "delta.pdf"),
    ]:
        hit = match_ax(label, candidates)
        assert hit is not None
        assert hit[0]["title"] == expected
        assert hit[0]["role"] == "listitem"

    # Main region excludes treeitems even by name; sidebar region explicitly targets treeitems.
    assert match_ax("Gallery", candidates, region="main") is None
    nav_hit = match_ax("Gallery", candidates, region="sidebar")
    assert nav_hit is not None and nav_hit[0]["role"] == "treeitem"


def test_click_with_modifiers_and_select_items_atomic_batch():
    async def run():
        s = Session(
            Config(provider="fake:scripted", decider="local", grounder="", autopilot=True, confirmations=False),
            ws=None,
        )
        s.mode = "dry-run"
        s.ring.push(_jpeg_frame(), seq=1)
        backend = _FakeLiveBackend()
        els = [
            {"role": "treeitem", "title": "Gallery", "label": "in:Navigation Pane", "x": 20, "y": 150, "w": 160, "h": 28},
            {"role": "listitem", "title": "one.pdf", "label": "in:Items View", "x": 300, "y": 140, "w": 400, "h": 30},
            {"role": "listitem", "title": "two.pdf", "label": "in:Items View", "x": 300, "y": 180, "w": 400, "h": 30},
        ]
        resolver = Resolver(lambda: asyncio.sleep(0, result=els), None, s.ring.newest)
        agent = LiveAgent(s, backend, resolver, None)

        listed = await agent.tool_list_ui_elements(filter=".pdf", region="main")
        assert listed["count"] == 2
        assert all(it["container"] == "in:Items View" for it in listed["items"])

        res = await agent.tool_select_items(["one.pdf", "two.pdf"], region="main")
        assert res["ok"] is True
        assert res["count"] == 2
        done = res["done"]
        assert any("click 500 155" in d for d in done)
        assert any("hold ctrl" in d for d in done)
        assert any("click 500 195" in d for d in done)
        assert any("release ctrl" in d for d in done)

        mod_res = await agent.tool_click(target="one.pdf", modifiers=["ctrl"])
        assert mod_res["ok"] is True
        assert mod_res["done"][0].startswith("hold ctrl")
        assert mod_res["done"][-1].startswith("release ctrl")

        # Cleanup releases ctrl even when the inner click fails mid-batch.
        cleaned = []
        orig_live_act = s.live_act

        async def _flaky(lines):
            if lines and lines[0].startswith("click ") and "500 195" in lines[0]:
                return ["error: boom"]
            if lines == ["release ctrl"]:
                cleaned.append(lines[0])
            return await orig_live_act(lines)

        s.live_act = _flaky
        fail_res = await agent.tool_select_items(["one.pdf", "two.pdf"], region="main")
        assert fail_res["ok"] is False
        assert "release ctrl" in cleaned

    asyncio.run(run())


def test_scroll_direction_and_scroll_until_stops_when_found_or_stagnant():
    def _solid_frame(color, seq, t):
        buf = BytesIO()
        Image.new("RGB", (640, 360), color).save(buf, "JPEG")
        return Frame(buf.getvalue(), 640, 360, t, seq=seq)

    class _SeqVisionProvider:
        coordinate_space = "norm1000"
        timing = None

        def __init__(self):
            self.replies = ["NO: header text", "NO: table loading", "YES: revenue graph visible"]
            self.idx = 0

        async def stream(self, msgs, *, images=(), max_tokens=64):
            reply = self.replies[min(self.idx, len(self.replies) - 1)]
            self.idx += 1
            yield reply

    async def run():
        s = Session(
            Config(provider="fake:scripted", decider="local", grounder="", autopilot=True, confirmations=False),
            ws=None,
        )
        s.mode = "dry-run"
        s.ring.push(_solid_frame((10, 10, 10), 1, s.clock.now()), seq=1)
        backend = _FakeLiveBackend()

        grounder = ProviderGrounder.__new__(ProviderGrounder)
        grounder.spec = "gemini:gemini-4-hydrogen"
        grounder.provider = _SeqVisionProvider()
        grounder.name = grounder.spec
        resolver = Resolver(None, grounder, s.ring.newest)
        agent = LiveAgent(s, backend, resolver, None)

        sc = await agent.tool_scroll(direction="down", amount="page")
        assert sc["ok"] is True
        assert any("scroll 371 187 0 840" in d for d in sc["done"])

        orig_live_act = s.live_act
        step_colors = [(40, 40, 40), (80, 140, 220)]

        async def _scrolling_act(lines):
            out = await orig_live_act(lines)
            if lines and lines[0].startswith("scroll ") and step_colors:
                c = step_colors.pop(0)
                seq = s.ring.newest().seq + 1
                s.ring.push(_solid_frame(c, seq, s.clock.now() + 0.2), seq=seq)
            return out

        s.live_act = _scrolling_act
        res = await agent.tool_scroll_until(goal="revenue graph", direction="down", max_steps=6)
        assert res["ok"] is True
        assert res["found"] is True
        assert res["steps"] == 2

        # End-of-page stagnation detection: wheel stalls -> switches to PageDown fallback -> stops cleanly.
        grounder.provider = _SeqVisionProvider()
        grounder.provider.replies = ["NO: not here"] * 5
        s.live_act = orig_live_act
        stag = await agent.tool_scroll_until(goal="nonexistent footer", direction="down", max_steps=8)
        assert stag["ok"] is True
        assert stag["found"] is False
        assert stag["steps"] == 3
        assert "end of scrollable" in stag["reason"]

    asyncio.run(run())


def test_live_watch_updates_overlay_automatically_on_frame_change_and_stops_cleanly():
    def _color_frame(color, seq):
        buf = BytesIO()
        Image.new("RGB", (640, 360), color).save(buf, "JPEG")
        return Frame(buf.getvalue(), 640, 360, float(seq), seq=seq)

    class _WatchVisionProvider:
        coordinate_space = "norm1000"
        timing = None

        def __init__(self):
            self.labels = ["2 fingers", "4 fingers"]
            self.calls = 0

        async def stream(self, msgs, *, images=(), max_tokens=32):
            out = self.labels[min(self.calls, len(self.labels) - 1)]
            self.calls += 1
            yield out

    async def run():
        emitted = []
        s = Session(Config(provider="fake:scripted", decider="local", grounder=""), ws=AsyncMock())

        async def _fake_emit(ev_type, **payload):
            emitted.append((ev_type, payload))

        s.emit = _fake_emit
        s.ring.push(_color_frame((15, 15, 15), 1), seq=1)

        grounder = ProviderGrounder.__new__(ProviderGrounder)
        grounder.spec = "gemini:gemini-4-hydrogen"
        grounder.provider = _WatchVisionProvider()
        grounder.name = grounder.spec
        resolver = Resolver(None, grounder, s.ring.newest)
        agent = LiveAgent(s, _FakeLiveBackend(), resolver, None)

        res = await agent.tool_start_live_watch(
            instruction="Count fingers held up cleanly",
            mode="overlay",
            overlay_id="fingers",
            interval_ms=400,
        )
        assert res["ok"] is True
        assert res["watching"] == "fingers"

        await asyncio.sleep(0.08)
        # Same static frame should not trigger a duplicate vision call yet.
        assert grounder.provider.calls == 1
        # Simulate webcam changing pixels automatically without any user command.
        s.ring.push(_color_frame((220, 220, 220), 2), seq=2)
        await asyncio.sleep(0.55)

        callouts = [
            p for et, p in emitted if et == "ink.draw" and p.get("params", {}).get("kind") == "callout"
        ]
        texts = [c["params"]["text"] for c in callouts]
        assert texts == ["2 fingers", "4 fingers"]
        assert all(c["params"]["id"] == "fingers" for c in callouts)

        stop_res = await agent.tool_stop_live_watch("fingers")
        assert stop_res["ok"] is True
        assert stop_res["stopped"] == 1
        assert "fingers" not in agent._watches

    asyncio.run(run())


def test_mutating_tool_pushes_fresh_frame_with_wait_true():
    class _WaitLiveBackend(_FakeLiveBackend):
        def __init__(self):
            super().__init__()
            self.wait_flags = []

        async def send_frame(self, frame, note="", *, wait=False):
            self.wait_flags.append(wait)
            self.frames.append(frame)
            return True

    async def run():
        s = Session(
            Config(provider="fake:scripted", decider="local", grounder="", autopilot=True, confirmations=False),
            ws=None,
        )
        s.mode = "dry-run"
        s.ring.push(_jpeg_frame(), seq=1)
        backend = _WaitLiveBackend()
        agent = LiveAgent(s, backend, Resolver(None, None, s.ring.newest), None)
        await agent._tool(LiveEvent("tool_call", call_id="s1", name="scroll", args={"direction": "down"}))
        return backend.wait_flags

    flags = asyncio.run(run())
    assert flags == [True]


def test_tier2_physical_crop_zoom_uses_native_420_grid_without_upscaling():
    import base64
    from freefall.live.grounding import Grounder3Tier

    class _GridProvider:
        def __init__(self):
            self.calls = []

        async def stream(self, msgs, *, images=(), max_tokens=128):
            self.calls.append((images[0].width, images[0].height, msgs[-1].content))
            yield "CELL: C4"

    class _FakeShellCrop:
        available = True

        async def capture_crop(self, x, y, *, coord_space="norm1000", size=420, frame_w=None, frame_h=None):
            return {
                "ok": True,
                "crop": {
                    "jpeg_base64": base64.b64encode(_jpeg_frame(420, 420).jpeg).decode("ascii"),
                    "crop_w": 420,
                    "crop_h": 420,
                    "crop_phys_x": 750,
                    "crop_phys_y": 330,
                    "virtual_origin_x": 0,
                    "virtual_origin_y": 0,
                    "dpi_scale": 1.25,
                },
            }

    s = Session(Config(provider="fake:scripted", decider="local"), ws=None)
    s.ring.push(_jpeg_frame(1920, 1080), seq=1)
    prov = _GridProvider()
    g3 = Grounder3Tier(s, _FakeShellCrop(), grounder_provider=prov)
    pt = asyncio.run(g3.zoom_ground_physical(500, 500, "Voice call icon"))
    assert prov.calls[0][0] == 420 and prov.calls[0][1] == 420
    # C4 = col 2.5 * 42 = 105, row 3.5 * 42 = 147 -> (750+105, 330+147) = (855, 477)
    assert pt == (855, 477)


def test_resolver_filters_top_titlebar_chrome_and_requires_high_confidence():
    class _LowConfDecider:
        def __init__(self):
            self.last_options = []

        async def decide(self, questions, text="", images=()):
            self.last_options = list(questions[0].options)
            return [Answer(name=questions[0].name, choice=self.last_options[0], confidence=0.55)]

    class _ExactGrounder:
        name = "gemini:gemini-4-hydrogen"

        async def locate(self, target, frame, *, region="all"):
            return (1182, 74)

    async def _fake_ax():
        return [
            {"role": "button", "title": "Close", "x": 1880, "y": 4, "w": 36, "h": 28},
            {"role": "button", "title": "Maximize", "x": 1840, "y": 4, "w": 36, "h": 28},
            {"role": "button", "title": "Settings cog", "x": 400, "y": 300, "w": 32, "h": 32},
        ]

    decider = _LowConfDecider()
    resolver = Resolver(_fake_ax, _ExactGrounder(), lambda: _jpeg_frame(1920, 1080), chooser=decider)
    found = asyncio.run(resolver.find("phone call icon"))
    assert all("Close" not in o and "Maximize" not in o for o in decider.last_options)
    assert found is not None and (found.x, found.y) == (1182, 74)
    assert found.via.startswith("grounder:")


def test_scroll_until_and_live_watch_pass_high_token_budget():
    seen_budgets = []

    class _BudgetProvider:
        coordinate_space = "norm1000"
        timing = None

        def __init__(self):
            self.scroll_calls = 0

        async def stream(self, msgs, *, images=(), max_tokens=32):
            seen_budgets.append(max_tokens)
            text = msgs[1].content.lower()
            if "scroll" in text or "current screen" in text:
                self.scroll_calls += 1
                yield "YES: Quarterly Graph visible" if self.scroll_calls >= 3 else "NO: still scrolling"
            else:
                yield "3 fingers"

    async def run():
        emitted = []
        s = Session(
            Config(provider="fake:scripted", decider="local", grounder="", autopilot=True, confirmations=False),
            ws=None,
        )

        async def _fake_emit(ev_type, **payload):
            emitted.append((ev_type, payload))

        s.emit = _fake_emit
        s.mode = "dry-run"
        s.ring.push(_jpeg_frame(640, 360), seq=1)

        grounder = ProviderGrounder.__new__(ProviderGrounder)
        grounder.spec = "gemini:gemini-4-hydrogen"
        grounder.provider = _BudgetProvider()
        grounder.name = grounder.spec
        resolver = Resolver(None, grounder, s.ring.newest)
        agent = LiveAgent(s, _FakeLiveBackend(), resolver, None)

        ran_lines = []
        orig_live_act = s.live_act

        async def _capture_act(lines):
            ran_lines.extend(lines)
            return await orig_live_act(lines)

        s.live_act = _capture_act

        stag = await agent.tool_scroll_until(goal="Quarterly Graph", direction="down", max_steps=6)
        assert stag["ok"] is True
        assert any("press pagedown" in d for d in ran_lines) and stag["steps"] == 3

        await agent.tool_start_live_watch(instruction="Count fingers", mode="overlay", overlay_id="w1", interval_ms=400)
        await asyncio.sleep(0.08)
        await agent.tool_stop_live_watch("w1")

    asyncio.run(run())
    assert seen_budgets and all(b >= 512 for b in seen_budgets)


def test_click_does_not_snap_raw_coords_onto_wrong_uia_node():
    async def _fake_ax():
        return [
            {"role": "button", "title": "Audio call", "x": 1166, "y": 58, "w": 32, "h": 32},
            {"role": "document", "title": "Main canvas", "x": 0, "y": 0, "w": 1200, "h": 800},
        ]

    async def run():
        s = Session(
            Config(provider="fake:scripted", decider="local", grounder="", autopilot=True, confirmations=False),
            ws=None,
        )
        s.mode = "dry-run"
        s.ring.push(_jpeg_frame(1920, 1080), seq=1)
        resolver = Resolver(_fake_ax, None, s.ring.newest)
        agent = LiveAgent(s, _FakeLiveBackend(), resolver, None)

        exact_near = await agent.tool_click(x=1150, y=74, unit="pixels")
        far = await agent.tool_click(x=400, y=400, unit="pixels")
        return exact_near, far

    exact_near, far = asyncio.run(run())
    assert exact_near["ok"] is True and any("click 1150 74" in d for d in exact_near["done"])
    assert far["ok"] is True and any("click 400 400" in d for d in far["done"])


def test_phonetic_indian_name_matching():
    from freefall.live.resolve import match_ax, phonetic_norm, phonetic_phrase_score

    assert phonetic_norm("Gurprit") == phonetic_norm("Gurpreet")
    assert phonetic_norm("Harshvardan") == phonetic_norm("Harshvardhan")
    assert phonetic_phrase_score("Gurprit", "Chat with Gurpreet Singh") >= 0.85
    assert phonetic_phrase_score("Harshvardan", "Harshvardhan Sharma") >= 0.85

    candidates = [
        {"role": "listitem", "title": "Gurpreet Singh", "label": "in:Chats", "x": 100, "y": 200, "w": 220, "h": 42},
        {"role": "listitem", "title": "Harshvardhan Sharma", "label": "in:Chats", "x": 100, "y": 260, "w": 220, "h": 42},
        {"role": "listitem", "title": "Siddharth Verma", "label": "in:Chats", "x": 100, "y": 320, "w": 220, "h": 42},
    ]
    assert match_ax("Gurprit", candidates)[0]["title"] == "Gurpreet Singh"
    assert match_ax("Harshvardan", candidates)[0]["title"] == "Harshvardhan Sharma"
    assert match_ax("Sidharth", candidates)[0]["title"] == "Siddharth Verma"


def test_click_text_right_click_and_multi_select_and_clean_label():
    class _FakeShell:
        available = True

        def __init__(self):
            self.clicks = []
            self.multi_calls = []

        async def uia_manifest(self):
            return {
                "ok": True,
                "manifest": {
                    "manifest_id": 1,
                    "process": "WhatsApp.exe",
                    "title": "WhatsApp - Gurpreet Singh",
                    "virtual_origin_x": 0,
                    "virtual_origin_y": 0,
                    "virtual_w": 2560,
                    "virtual_h": 1600,
                    "elements": [
                        {"id": 1, "name": "Gurpreet Singh", "role": "Text", "x": 420, "y": 40, "w": 180, "h": 30},
                    ],
                },
            }

        async def capture_ocr(self, rect=None, coord_space="norm1000", frame_w=None, frame_h=None):
            return {
                "ok": True,
                "ocr": {
                    "origin_x": -1920,
                    "origin_y": 0,
                    "text": "Send hi later\nSend hi later",
                    "lines": [
                        {"text": "Send hi later", "x": 100, "y": 200, "w": 160, "h": 24},
                        {"text": "Send hi later", "x": 100, "y": 500, "w": 160, "h": 24},
                    ],
                },
            }

        async def input_click(self, x, y, *, button="left", count=1, hover_ms=0, modifiers=None):
            self.clicks.append((x, y, button, count, hover_ms, list(modifiers or ())))
            return {"ok": True, "via": "hid-events", "x": x, "y": y}

        async def multi_select_points(self, points, *, button="left", modifier="ctrl", first_unmodified=True):
            self.multi_calls.append((list(points), button, modifier, first_unmodified))
            return {"ok": True, "via": "multi-select"}

    async def run():
        s = Session(
            Config(provider="fake:scripted", decider="local", grounder="", autopilot=True, confirmations=False),
            ws=None,
        )
        s.mode = "drive"
        s.ring.push(_jpeg_frame(1920, 1080), seq=1)
        els = [
            {"role": "listitem", "title": "first.pdf", "label": "in:Items View", "x": 300, "y": 140, "w": 400, "h": 30},
            {"role": "listitem", "title": "second.pdf", "label": "in:Items View", "x": 300, "y": 180, "w": 400, "h": 30},
        ]
        agent = LiveAgent(s, _FakeLiveBackend(), Resolver(lambda: asyncio.sleep(0, result=els), None, s.ring.newest), None)
        agent.shell = _FakeShell()
        agent.grounder3.shell = agent.shell

        res = await agent.tool_click_text(query="Send hi later", button="right", occurrence="last", modifiers=["ctrl"])
        ok_ctx, _ = await agent.verify_active_context("Gurprit")
        bad_ctx, _ = await agent.verify_active_context("Aman")
        ms = await agent.tool_multi_select(["first.pdf", "second.pdf"], modifier="shift", region="main")
        assert agent._clean_overlay_label("Solid Fill Head") == ""
        assert agent._clean_overlay_label("3") == "3"
        return res, agent.shell.clicks, ok_ctx, bad_ctx, ms, agent.shell.multi_calls

    res, clicks, ok_ctx, bad_ctx, ms, multi_calls = asyncio.run(run())
    assert res["ok"] is True
    # Last occurrence center: (-1920 + 100 + 80, 0 + 500 + 12) = (-1740.0, 512.0)
    assert clicks == [(-1740.0, 512.0, "right", 1, 120, ["ctrl"])]
    assert ok_ctx is True and bad_ctx is False
    assert ms["ok"] is True and multi_calls and multi_calls[0][2] == "shift"


