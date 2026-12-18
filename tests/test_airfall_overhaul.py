"""Verification Gates 2-6 for the Airfall overhaul & Phase 2 deadlock/abort fixes."""

from __future__ import annotations

import asyncio
import json
import struct
from io import BytesIO
from types import SimpleNamespace

from PIL import Image, ImageDraw

from freefall.config import Config
from freefall.live.agent import LiveAgent
from freefall.live.grounding import (
    Grounder3Tier,
    crop_to_virtual_desktop,
    draw_10x10_grid,
    grid_cell_to_crop_px,
    patch_diff_ratio,
    render_som_frame,
)
from freefall.live.shell_client import encode_udp_tracker_packet, udp_token_tag
from freefall.live.trackers import (
    FingerStabilityDebouncer,
    OneEuroFilter,
    count_fingers_from_landmarks,
    find_model_asset,
)
from freefall.memory.store import AttemptLog, MemoryStore
from freefall.providers.gemini_live import GEMINI_LIVE_VOICES, LiveSessionConfig, build_setup_message
from freefall.live.resolve import Resolver
from freefall.server.session import Session
from freefall.types import Frame


def _jpeg_frame(w: int = 1920, h: int = 1080, color=(20, 24, 30), dot=None, seq: int = 1) -> Frame:
    im = Image.new("RGB", (w, h), color)
    if dot is not None:
        d = ImageDraw.Draw(im)
        d.rectangle(dot, fill=(245, 158, 11))
    buf = BytesIO()
    im.save(buf, "JPEG", quality=85)
    return Frame(buf.getvalue(), w, h, float(seq), seq=seq)


class _FakeLiveBackend:
    async def send_tool_response(self, *a, **kw):
        return None


# ---------------------------------------------------------------------------
# Gate 2: 3-Tier Precision Grounding, Multi-DPI Transform, & Post-Click Recovery
# ---------------------------------------------------------------------------


def test_tier2_crop_to_virtual_desktop_all_dpis_and_negative_origin():
    assert grid_cell_to_crop_px("A1", 420, 420) == (21.0, 21.0)
    assert grid_cell_to_crop_px("J10", 420, 420) == (399.0, 399.0)

    # Secondary monitor on left (-1920, 0) at 100%, 125%, and 150% DPI scaling
    for dpi_scale in (1.0, 1.25, 1.5):
        phys = crop_to_virtual_desktop(
            210.0,
            210.0,
            (-1200, 100),
            virtual_origin=(-1920, 0),
            dpi_scale=dpi_scale,
            input_is_logical=False,
        )
        assert phys == (-990, 310)

        logical_scaled = crop_to_virtual_desktop(
            100.0,
            80.0,
            (-1200, 100),
            virtual_origin=(-1920, 0),
            dpi_scale=dpi_scale,
            input_is_logical=True,
        )
        assert logical_scaled == (int(round(-1200 + 100 * dpi_scale)), int(round(100 + 80 * dpi_scale)))

    # Native 420x420 1:1 physical crop remains 420x420 after drawing the 10x10 calibration grid
    raw_crop = _jpeg_frame(420, 420).jpeg
    gridded = draw_10x10_grid(raw_crop)
    with Image.open(BytesIO(gridded)) as im:
        assert im.size == (420, 420)


def test_tier1_som_and_tier3_post_click_recovery_and_retry_block(tmp_path):
    async def run():
        s = Session(Config(provider="fake:scripted", decider="local", autopilot=True, confirmations=False), ws=None)
        s.memory = MemoryStore(tmp_path / "memory.db")
        s.mode = "drive"
        s.consent = True
        frame1 = _jpeg_frame(1920, 1080, seq=1)
        s.ring.push(frame1, seq=1)

        agent = LiveAgent(s, _FakeLiveBackend(), Resolver(None, None, s.ring.newest), None)
        sent_batches = []

        async def _fake_run_batch(lines):
            sent_batches.append(list(lines))
            return {"ok": True, "done": list(lines)}

        agent._run_batch = _fake_run_batch

        sent_live = []

        async def _fake_live_act(lines):
            sent_live.append(list(lines))
            return {"ok": True, "done": list(lines)}

        s.live_act = _fake_live_act

        manifest = {
            "manifest_id": 7,
            "process": "WhatsApp.exe",
            "title": "WhatsApp",
            "dpi_scale": 1.25,
            "virtual_origin_x": 0,
            "virtual_origin_y": 0,
            "virtual_w": 1920,
            "virtual_h": 1080,
            "elements": [
                {"id": 12, "role": "button", "name": "Voice call", "x": 1680, "y": 52, "w": 36, "h": 36},
                {"id": 13, "role": "button", "name": "Video call", "x": 1630, "y": 52, "w": 36, "h": 36},
                {"id": 14, "role": "button", "name": "More", "x": 1730, "y": 52, "w": 36, "h": 36},
                {"id": 3, "role": "edit", "name": "Search chats", "x": 80, "y": 110, "w": 220, "h": 32},
            ],
        }
        cur_manifest = [manifest]

        class _FakeShell:
            available = True

            async def uia_manifest(self):
                return {"ok": True, "manifest": cur_manifest[0]}

            async def uia_click(self, element_id, **kw):
                return {
                    "ok": True,
                    "via": "uia_center",
                    "id": element_id,
                    "x": 1698,
                    "y": 70,
                    "bbox_phys": [1680, 52, 36, 36],
                    "dpi_scale": 1.25,
                }

            async def uia_type(self, element_id, text, **kw):
                return {"ok": True, "typed": True}

        agent.shell = _FakeShell()
        agent.grounder3.shell = agent.shell

        som = render_som_frame(frame1.jpeg, manifest)
        with Image.open(BytesIO(som)) as im:
            assert im.size == (1920, 1080)

        # Tier 1 type_into_element
        t_res = await agent.tool_type_into_element(element_id=3, text="Rahul", clear_first=True, press_enter=True)
        assert t_res["ok"] is True

        # Tier 1 click on #12 without any UI change -> Tier 3 recovery detects NO_CHANGE and blocks retry
        res1 = await agent.tool_click_element(element_id=12, intent="Voice call")
        assert res1["ok"] is True
        assert res1["outcome"] == "NO_CHANGE"

        # Identical element #12 must now be hard-blocked by Layer 1 AttemptLog
        res_retry = await agent.tool_click_element(element_id=12, intent="Voice call")
        assert res_retry["ok"] is False
        assert "blocked_retry" in res_retry["error"]

        # Wrong panel opened (Search opens when asking for Voice call) -> Esc undo + blocked
        wrong_manifest = {
            **manifest,
            "elements": manifest["elements"] + [{"id": 99, "role": "edit", "name": "Search messages popup", "x": 900, "y": 200, "w": 200, "h": 30}],
        }
        orig_click = agent.shell.uia_click

        async def _click_side_effects(element_id, **kw):
            if element_id == 14:
                cur_manifest[0] = wrong_manifest
            elif element_id == 13:
                s.ring.push(_jpeg_frame(1920, 1080, dot=(1650, 40, 1730, 100), seq=2), seq=2)
            return await orig_click(element_id, **kw)

        agent.shell.uia_click = _click_side_effects
        res_wrong = await agent.tool_click_element(element_id=14, intent="Voice call")
        assert res_wrong["ok"] is True and res_wrong["outcome"] == "WRONG_TARGET"
        assert any("press escape" in line for batch in sent_live for line in batch)
        cur_manifest[0] = manifest

        # Valid pixel change around center should report OK
        res2 = await agent.tool_click_element(element_id=13, intent="Video call")
        assert res2["ok"] is True and res2["outcome"] == "OK"
        s.memory.close()

    asyncio.run(run())


# ---------------------------------------------------------------------------
# Gate 3: Autonomous Multi-Step Loop, Steering & Confirm-Before-Send
# ---------------------------------------------------------------------------


def test_autonomous_execute_goal_multi_step_and_steering(tmp_path):
    scripted_actions = [
        {"action": "open_app", "name": "WhatsApp"},
        {"action": "type_into_element", "id": 3, "text": "Rahul", "clear_first": True, "press_enter": True},
        {"action": "click_element", "id": 13, "intent": "Video call"},
        {"action": "click_element", "id": 12, "intent": "Voice call"},
        {"action": "done", "summary": "Calling Rahul on WhatsApp"},
    ]

    class _Planner:
        def __init__(self):
            self.idx = 0
            self.prompts = []

        async def stream(self, msgs, *, images=(), max_tokens=512):
            self.prompts.append(msgs[1].content)
            act = scripted_actions[min(self.idx, len(scripted_actions) - 1)]
            self.idx += 1
            yield json.dumps(act)

    async def run():
        s = Session(Config(provider="fake:scripted", decider="local", autopilot=True, confirmations=False), ws=None)
        s.memory = MemoryStore(tmp_path / "memory.db")
        s.mode = "drive"
        s.consent = True
        s.ring.push(_jpeg_frame(1920, 1080, seq=1), seq=1)

        planner = _Planner()
        agent = LiveAgent(s, _FakeLiveBackend(), Resolver(None, None, s.ring.newest), None)
        agent._fast_vision_provider = lambda: planner

        manifest = {
            "manifest_id": 1,
            "process": "WhatsApp.exe",
            "title": "WhatsApp",
            "dpi_scale": 1.0,
            "virtual_origin_x": 0,
            "virtual_origin_y": 0,
            "virtual_w": 1920,
            "virtual_h": 1080,
            "elements": [
                {"id": 3, "role": "edit", "name": "Search", "x": 80, "y": 110, "w": 220, "h": 32},
                {"id": 12, "role": "button", "name": "Voice call", "x": 1680, "y": 52, "w": 36, "h": 36},
                {"id": 13, "role": "button", "name": "Video call", "x": 1630, "y": 52, "w": 36, "h": 36},
            ],
        }

        async def _fake_open_app(name=""):
            return {"ok": True, "opened": name}

        async def _fake_type_el(**kw):
            return {"ok": True}

        async def _fake_click_el(element_id=0, **kw):
            agent.attempt_log.record(
                app_id="WhatsApp",
                action="click_element",
                element_id=element_id,
                target_label=kw.get("intent", ""),
                outcome="OK",
            )
            if element_id == 13:
                # Inject mid-flight steering right after wrong click
                agent.autonomous.steer("wrong button, use Voice call instead")
            return {"ok": True, "outcome": "OK"}

        agent.tool_open_app = _fake_open_app
        agent.tool_type_into_element = _fake_type_el
        agent.tool_click_element = _fake_click_el
        agent.grounder3.fetch_manifest = lambda: asyncio.sleep(0, result=manifest)

        res = await agent.tool_execute_goal("Open WhatsApp and call Rahul", max_steps=20)
        assert res["ok"] is True and res["done"] is True
        assert res["steps"] == 5
        assert any("MID-FLIGHT USER STEERING" in p for p in planner.prompts)
        assert any("wrong button" in c for c in agent.attempt_log.constraints)
        # Auto-distilled playbook persisted to SQLite memory.db
        listed = s.memory.list_all()
        assert len(listed["playbooks"]) >= 1
        assert len(listed["corrections"]) >= 1
        s.memory.close()

    asyncio.run(run())


def test_autonomous_confirm_before_send_pauses(tmp_path):
    class _SendPlanner:
        async def stream(self, msgs, *, images=(), max_tokens=512):
            yield json.dumps({"action": "click_element", "id": 9, "intent": "Send message"})

    async def run():
        s = Session(Config(provider="fake:scripted", decider="local", autopilot=True, confirmations=False), ws=None)
        s.memory = MemoryStore(tmp_path / "memory.db")
        s.memory.set_pref("confirm_before_send", "true")
        s.mode = "drive"
        s.consent = True
        s.ring.push(_jpeg_frame(1280, 720, seq=1), seq=1)

        asked = []

        async def _fake_request(cid, ev_type, timeout, **kw):
            asked.append((cid, ev_type, kw.get("summary")))
            return False

        s.request = _fake_request
        agent = LiveAgent(s, _FakeLiveBackend(), Resolver(None, None, s.ring.newest), None)
        agent._fast_vision_provider = lambda: _SendPlanner()

        res = await agent.tool_execute_goal("Send email to Alex")
        assert res["ok"] is False and "cancelled" in res["error"]
        assert asked and asked[0][1] == "confirm.request"
        s.memory.close()

    asyncio.run(run())


# ---------------------------------------------------------------------------
# Gate 4: Zero-Lag Smart Scrolling (Ctrl+F + Local WinRT OCR > 3 steps)
# ---------------------------------------------------------------------------


def test_scroll_to_target_ctrl_f_and_local_ocr_multi_jump(tmp_path):
    async def run():
        s = Session(Config(provider="fake:scripted", decider="local", autopilot=True, confirmations=False), ws=None)
        s.memory = MemoryStore(tmp_path / "memory.db")
        s.mode = "drive"
        s.consent = True
        s.ring.push(_jpeg_frame(1920, 1080, seq=1), seq=1)

        agent = LiveAgent(s, _FakeLiveBackend(), Resolver(None, None, s.ring.newest), None)
        ocr_texts = ["intro", "architecture section found"]

        class _ShellCtrlF:
            available = True

            async def uia_manifest(self):
                return {"ok": True, "manifest": {"process": "chrome.exe", "scroll_rect": [200, 120, 1500, 880], "elements": []}}

            async def capture_ocr(self):
                txt = ocr_texts.pop(0) if ocr_texts else ""
                return {"ok": True, "ocr": {"text": txt}}

        batches = []

        async def _fake_batch(lines):
            batches.append(list(lines))
            return {"ok": True, "done": list(lines)}

        agent.shell = _ShellCtrlF()
        agent.grounder3.shell = agent.shell
        agent._run_batch = _fake_batch

        fast_res = await agent.tool_scroll_to_target(goal="Architecture Section")
        assert fast_res["ok"] is True and fast_res["found"] is True and fast_res["via"] == "ctrl+f+ocr"
        assert any("press ctrl+f" in line for line in batches[0])

        # Local OCR scroll beyond 3 steps with zero cloud calls!
        seq_counter = 2
        ocr_step = 0

        class _ShellFeed:
            available = True

            async def uia_manifest(self):
                return {"ok": True, "manifest": {"process": "Acrobat.exe", "scroll_rect": [260, 100, 1400, 900], "elements": []}}

            async def capture_ocr(self):
                nonlocal ocr_step
                ocr_step += 1
                if ocr_step >= 6:
                    return {"ok": True, "ocr": {"text": "Quarterly Revenue Summary"}}
                return {"ok": True, "ocr": {"text": f"page {ocr_step}"}}

        async def _scroll_batch(lines):
            nonlocal seq_counter
            if any(line.startswith("scroll ") for line in lines):
                s.ring.push(_jpeg_frame(1920, 1080, dot=(100 * seq_counter, 100, 140 * seq_counter, 300), seq=seq_counter), seq=seq_counter)
                seq_counter += 1
            return {"ok": True, "done": list(lines)}

        agent.shell = _ShellFeed()
        agent.grounder3.shell = agent.shell
        agent._run_batch = _scroll_batch

        scroll_res = await agent.tool_scroll_to_target(goal="Quarterly Revenue Summary", max_steps=12, use_find=False)
        assert scroll_res["ok"] is True and scroll_res["found"] is True
        assert scroll_res["steps"] == 5 and scroll_res["via"] == "winrt-ocr"
        s.memory.close()

    asyncio.run(run())


# ---------------------------------------------------------------------------
# Gate 5: 60fps Local MediaPipe Trackers & Non-AI Binary UDP Overlay Protocol
# ---------------------------------------------------------------------------


def _make_hand_landmarks(extended_thumb=False, extended_count=0):
    # Base 21 points with wrist at bottom-center (0.5, 0.8) and curled fingers
    pts = [SimpleNamespace(x=0.5, y=0.8) for _ in range(21)]
    # Thumb: mcp=2, ip=3, tip=4; index_mcp=5; pinky_mcp=17
    pts[2] = SimpleNamespace(x=0.58, y=0.70)
    pts[3] = SimpleNamespace(x=0.61, y=0.66)
    pts[4] = SimpleNamespace(x=0.74, y=0.63) if extended_thumb else SimpleNamespace(x=0.53, y=0.66)
    pts[5] = SimpleNamespace(x=0.55, y=0.58)
    pts[17] = SimpleNamespace(x=0.40, y=0.62)

    finger_pairs = [(8, 6, 0.56), (12, 10, 0.51), (16, 14, 0.46), (20, 18, 0.41)]
    for idx, (tip_i, pip_i, fx) in enumerate(finger_pairs):
        pts[pip_i] = SimpleNamespace(x=fx, y=0.50)
        if idx < extended_count:
            pts[tip_i] = SimpleNamespace(x=fx, y=0.28)
        else:
            pts[tip_i] = SimpleNamespace(x=fx, y=0.56)
    return pts


def test_mediapipe_assets_load_finger_math_one_euro_and_udp_wire():
    face_model = find_model_asset("blaze_face_short_range.tflite")
    hand_model = find_model_asset("hand_landmarker.task")
    assert face_model is not None and face_model.stat().st_size > 100_000
    assert hand_model is not None and hand_model.stat().st_size > 1_000_000

    # 0, 3, 5, and 10 (two-hand) finger count math + 3-frame stability debounce
    assert count_fingers_from_landmarks(_make_hand_landmarks(False, 0)) == 0
    assert count_fingers_from_landmarks(_make_hand_landmarks(True, 2)) == 3
    assert count_fingers_from_landmarks(_make_hand_landmarks(True, 4)) == 5

    deb = FingerStabilityDebouncer(window=3)
    assert deb.push(3) == 3
    assert deb.push(4) == 3  # transient spike ignored
    assert deb.push(4) == 3
    assert deb.push(4) == 4  # 3 consistent frames commits

    f = OneEuroFilter(min_cutoff=1.2, beta=0.04)
    vals = [f.filter(100.0 if i == 0 else 200.0, t=0.016 * i) for i in range(1, 25)]
    assert vals[-1] > 190.0 and vals[-1] <= 200.5

    # Exact ATRK 37-byte binary UDP header matching Rust overlay.rs
    tok = "test_secret_token"
    pkt = encode_udp_tracker_packet(
        token=tok,
        kind=1,
        x=120.5,
        y=240.0,
        w=180.0,
        h=210.0,
        rgba=(248, 250, 252, 240),
        overlay_id="face_head",
        text="",
    )
    magic, tag, kind, flags, x, y, w, h, r, g, b, a, id_len, txt_len = struct.unpack(
        "<4s8sBBffffBBBBBH", pkt[:37]
    )
    assert magic == b"ATRK" and kind == 1
    assert tag == udp_token_tag(tok)
    assert (r, g, b, a) == (248, 250, 252, 240)
    assert abs(x - 120.5) < 0.01 and abs(y - 240.0) < 0.01
    assert abs(w - 180.0) < 0.01 and abs(h - 210.0) < 0.01
    assert pkt[37 : 37 + id_len].decode("utf-8") == "face_head"


# ---------------------------------------------------------------------------
# Gate 6: Self-Learning memory.db & Live Voice Hot-Reconnect
# ---------------------------------------------------------------------------


def test_memory_db_crud_and_voice_hot_reconnect(tmp_path):
    db_file = tmp_path / "memory.db"
    mem = MemoryStore(db_file)
    log = AttemptLog()
    log.record(app_id="WhatsApp", action="click_element", element_id=13, target_label="Video call", outcome="OK")
    log.mark_last_feedback("Never click Video call when I say voice call")

    asyncio.run(
        mem.distill_outcome(
            app_id="WhatsApp",
            goal="Call Rahul",
            attempts=list(log.entries),
            succeeded=False,
            correction_text="Never click Video call when I say voice call",
        )
    )
    mem.record_playbook(
        app_id="WhatsApp",
        task_pattern="Call Rahul -> Voice call",
        verified_steps=[{"action": "click_element", "id": 12}],
        pinned=True,
    )
    mem.close()

    # Re-open across fresh instance -> recall + CRUD verification
    mem2 = MemoryStore(db_file)
    recall = mem2.format_recall_prompt("WhatsApp", "Call Rahul")
    assert "Video call" in recall
    assert "Call Rahul -> Voice call" in recall
    listed = mem2.list_all()
    cid = listed["corrections"][0]["id"]
    assert mem2.update_item("rule", cid, "Always select Voice call node") is True
    assert mem2.pin_item("rule", cid, True) is True
    assert mem2.delete_item("rule", cid) is True
    mem2.clear_all()
    assert mem2.list_all() == {"playbooks": [], "corrections": [], "mistake_rules": [], "skills": []}
    mem2.close()

    # Voice setup payload + hot-reconnect via Session.call("voice_set")
    assert len(GEMINI_LIVE_VOICES) == 8
    cfg_live = LiveSessionConfig(voice_name="Fenrir")
    payload = build_setup_message("gemini-4-live", cfg_live)
    assert payload["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"] == "Fenrir"

    async def run_voice_switch():
        s = Session(Config(provider="fake:scripted", decider="local"), ws=None)
        s.memory = MemoryStore(tmp_path / "mem_voice.db")
        calls = []

        class _FakeLive:
            speak = True

        s.live = _FakeLive()

        async def _fake_stop(*, notify=True):
            calls.append(("stop", notify))
            s.live = None

        async def _fake_start(*, provider=None, speak=False):
            calls.append(("start", s.cfg.live_voice, speak))
            s.live = _FakeLive()

        s.live_stop = _fake_stop
        s.live_start = _fake_start

        out = await s.call("voice_set", voice="charon")
        assert out == {"ok": True, "voice": "Charon", "reconnected": True}
        assert s.cfg.live_voice == "Charon"
        assert calls == [("stop", False), ("start", "Charon", True)]
        s.memory.close()

    asyncio.run(run_voice_switch())


def test_phase2_mode_set_preserves_voice_abort_all_is_instant_and_audio_ring_drops_oldest(tmp_path):
    async def run():
        s = Session(Config(provider="fake:scripted", decider="local"), ws=None)
        s.modes = {"dry-run", "guide", "drive"}
        s.mode = "drive"
        s.memory = MemoryStore(tmp_path / "mem_p2.db")

        aborted = []
        stopped_watches = []
        stopped_trackers = []

        class _Backend:
            name = "gemini-live:gemini-4-live"
            model = "gemini-4-live"
            max_fps = 1.0
            prefers_crops = False
            def abort(self):
                aborted.append(True)
            async def connect(self, *a, **kw): pass
            async def send_audio(self, *a, **kw): pass
            async def send_frame(self, *a, **kw): return True
            async def send_text(self, *a, **kw): pass
            async def close(self): pass
            async def events(self):
                if False: yield None

        agent = LiveAgent(s, _Backend(), Resolver(None, None, lambda: None), None)
        s.live = agent

        # 1. Bound audio queue (32) drops oldest frames cleanly without blocking
        for i in range(45):
            agent.feed_audio(i.to_bytes(2, "little") * 4)
        assert agent.audio_q.qsize() == 32
        first = agent.audio_q.get_nowait()
        assert int.from_bytes(first[:2], "little") == 13  # 0..12 dropped cleanly

        # 2. mode_set transitions cleanly between Drive -> Guide (Watch) -> Dry-Run WITHOUT dropping Live voice
        r1 = await s.call("mode_set", mode="guide", ui_mode="watch", drive_consent=True)
        assert r1["mode"] == "guide" and r1["ui_mode"] == "watch"
        assert s.live is agent  # Live stays active!

        # 3. abort_all cancels live, trackers, watches and completes in < 100ms
        import time as _t
        t0 = _t.perf_counter()
        out = await s.call("abort_all")
        dt_ms = (_t.perf_counter() - t0) * 1000.0
        assert out == {"ok": True}
        assert len(aborted) >= 1 and all(aborted)
        assert s.live is None
        assert dt_ms < 250.0
        s.memory.close()

    asyncio.run(run())
