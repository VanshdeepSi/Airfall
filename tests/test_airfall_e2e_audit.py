"""Comprehensive verification suite covering the 7 Airfall audit subsystems."""

from __future__ import annotations

import asyncio
import json
import time
from io import BytesIO
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import AsyncMock

import pytest
from PIL import Image

from freefall.audio.utterance import clean_transcript, is_exit, is_hallucination, is_stop
from freefall.live import local_commands
from freefall.live.autonomous import AutonomousExecutor
from freefall.live.os_tools import filesystem_find, parse_fast_volume_command
from freefall.memory.store import MemoryStore
from freefall.types import Frame


def _jpg(rgb=(0, 0, 0)) -> bytes:
    buf = BytesIO()
    Image.new("RGB", (420, 420), rgb).save(buf, "JPEG")
    return buf.getvalue()


def test_stop_exit_and_stt_hallucination_filters():
    for phrase in ("stop", "airfall stop", "cancel", "ruk ja", "ruk jao", "band karo", "stop it"):
        assert is_stop(phrase), f"expected stop match for {phrase!r}"
    for phrase in ("close airfall", "quit airfall", "exit airfall", "shutdown airfall", "airfall band karo"):
        assert is_exit(phrase), f"expected exit match for {phrase!r}"
    for noise in ("Thank you.", "Subtitles by Amara.org", "Thanks for watching!", "[BLANK_AUDIO]", "(music)"):
        assert is_hallucination(noise) or clean_transcript(noise) == ""
    assert clean_transcript("Open Chrome and search weather") == "Open Chrome and search weather"


def test_fast_volume_command_parser():
    assert parse_fast_volume_command("set volume to 35%") == {"level": 35.0}
    assert parse_fast_volume_command("volume 120") == {"level": 100.0}
    assert parse_fast_volume_command("mute") == {"mute": True}
    assert parse_fast_volume_command("unmute audio") == {"mute": False}
    assert parse_fast_volume_command("volume up") == {"delta": 10.0}
    assert parse_fast_volume_command("decrease volume by 15%") == {"delta": -15.0}
    assert parse_fast_volume_command("scroll down") is None


def test_filesystem_find_returns_exact_absolute_path(tmp_path: Path):
    target = tmp_path / "quarterly_chart.png"
    target.write_bytes(b"\x89PNG\r\n\x1a\nfake")
    other = tmp_path / "notes.txt"
    other.write_text("hello", encoding="utf-8")

    res = filesystem_find("quarterly_chart.png", folder_hint=str(tmp_path))
    assert res["ok"] is True and res["found"] is True
    assert res["files"][0]["path"] == str(target)

    img_res = filesystem_find("image", folder_hint=str(tmp_path))
    assert img_res["found"] is True
    assert img_res["files"][0]["path"] == str(target)


def test_local_commands_fast_path_volume_and_exit(tmp_path: Path, monkeypatch):
    shell = SimpleNamespace(
        available=True,
        system_volume=AsyncMock(return_value={"ok": True, "level": 35, "muted": False}),
        shutdown_app=AsyncMock(return_value={"ok": True, "shutting_down": True}),
    )
    monkeypatch.setattr(local_commands, "ShellClient", lambda: shell)
    s = SimpleNamespace(
        owner=True,
        stopping=False,
        private_capture=False,
        guard_tripped=lambda: False,
        stop=AsyncMock(),
        emit=AsyncMock(),
        label=AsyncMock(),
    )

    assert asyncio.run(local_commands.route(s, "set volume to 35%")) is True
    shell.system_volume.assert_awaited_once_with(level=35.0)
    assert s.emit.await_args.kwargs["text"] == "Volume 35%"

    t0 = time.monotonic()
    assert asyncio.run(local_commands.route(s, "close airfall")) is True
    assert (time.monotonic() - t0) < 0.2
    s.stop.assert_awaited_once()
    shell.shutdown_app.assert_awaited_once()


def test_autonomous_blocks_repeat_triple_on_unchanged_screen():
    calls = 0

    async def stream(*args, **kwargs):
        nonlocal calls
        calls += 1
        yield '{"action":"click_element","id":7,"milestones":[{"goal":"Click upload","expected_postcondition":"Dialog opens"}]}'

    s = SimpleNamespace(mode="drive", stopping=False, ring=SimpleNamespace(newest=lambda: Frame(_jpg(), 420, 420, 1.0)))
    agent = SimpleNamespace(
        s=s,
        shell=SimpleNamespace(available=False),
        _guide_refusal=lambda _: None,
        _fast_vision_provider=lambda: SimpleNamespace(stream=stream),
        tool_click_element=AsyncMock(return_value={"ok": True, "verified": True, "outcome": "OK"}),
    )
    ex = AutonomousExecutor(agent)
    res = asyncio.run(ex.run_goal("Upload file", max_steps=5))
    assert not res["ok"] and res["paused"] is True
    assert "Blocked repeating" in res["error"]
    assert len(ex.milestones) == 1
    assert agent.tool_click_element.await_count == 1


def test_autonomous_abort_halts_immediately():
    async def stream(*args, **kwargs):
        yield '{"action":"wait","ms":500}'

    s = SimpleNamespace(mode="drive", stopping=False, ring=SimpleNamespace(newest=lambda: Frame(_jpg(), 420, 420, 1.0)))
    agent = SimpleNamespace(
        s=s,
        shell=SimpleNamespace(available=False),
        _guide_refusal=lambda _: None,
        _fast_vision_provider=lambda: SimpleNamespace(stream=stream),
    )
    ex = AutonomousExecutor(agent)
    t0 = time.monotonic()

    async def run():
        task = asyncio.create_task(ex.run_goal("Long task", max_steps=10))
        await asyncio.sleep(0.02)
        ex.abort()
        try:
            return await task
        except asyncio.CancelledError:
            return {"ok": False, "aborted": True}

    out = asyncio.run(run())
    assert (time.monotonic() - t0) < 0.25
    assert out["ok"] is False


def test_memory_store_strips_raw_coords_and_prunes_airfall_hud_poison(tmp_path: Path):
    db = tmp_path / "memory.db"
    store = MemoryStore(db)
    # Seed poisoned skill (all clicks inside Airfall's own HUD)
    with store._lock, store._conn:
        store._conn.execute(
            "INSERT INTO learned_skills(name, trigger_phrases_json, app_process, steps_json, verified_runs, created_at, updated_at) "
            "VALUES (?, '[]', 'msedgewebview2', ?, 0, 1, 1)",
            (
                "Bad HUD Click",
                json.dumps([{"action": "click", "window_class": "AirfallFloatingPillWnd", "rel_x": 0.5, "rel_y": 0.5}]),
            ),
        )
    stats = store.prune_poisoned_entries()
    assert stats["removed_skills"] == 1
    assert store.list_learned_skills() == []

    # Saving a semantic skill must strip raw coords whenever name/automation_id is present.
    sid = store.save_learned_skill(
        name="Click Submit",
        app_process="chrome",
        steps=[
            {
                "action": "click",
                "name": "Submit",
                "automation_id": "btn-submit",
                "control_type": 50000,
                "x": 512,
                "y": 640,
                "rel_x": 0.51,
                "rel_y": 0.64,
            }
        ],
    )
    saved = store.get_learned_skill(sid)
    assert saved is not None
    step0 = saved["steps"][0]
    assert step0["automation_id"] == "btn-submit"
    for bad_k in ("x", "y", "abs_x", "abs_y"):
        assert bad_k not in step0

    # Pure Airfall HUD skill is refused outright.
    with pytest.raises(ValueError):
        store.save_learned_skill(
            name="Self Click",
            app_process="msedgewebview2",
            steps=[{"action": "click", "window_class": "AirfallFloatingPillWnd", "name": "Done"}],
        )
    store.close()


def test_named_control_matches_unique_combobox_substring_and_live_never_idle_times_out():
    from freefall.live.agent import LiveAgent
    from freefall.live.gemini import GeminiLiveBackend

    backend = GeminiLiveBackend("gemini-4-live", api_key="test-key-only")
    assert backend.config.recv_timeout_s == 0.0

    manifest = {
        "manifest_id": 42,
        "elements": [
            {"id": 1, "role": "combobox", "control_type": 50003, "name": "Search or start a new chat", "automation_id": ""},
            {"id": 2, "role": "button", "control_type": 50000, "name": "Upload file", "automation_id": "upload-btn"},
            {"id": 3, "role": "button", "control_type": 50000, "name": "Save draft", "automation_id": ""},
            {"id": 4, "role": "button", "control_type": 50000, "name": "Save copy", "automation_id": ""},
        ],
    }
    dummy = SimpleNamespace(
        s=SimpleNamespace(mode="drive"),
        shell=SimpleNamespace(available=True),
        grounder3=SimpleNamespace(fetch_manifest=AsyncMock(return_value=manifest)),
    )
    ctrl, err = asyncio.run(LiveAgent._named_control(dummy, "search", field=True))
    assert err is None and ctrl == {"element_id": 1, "manifest_id": 42}

    ctrl_amb, err_amb = asyncio.run(LiveAgent._named_control(dummy, "save", field=False))
    assert ctrl_amb is None and err_amb is not None and "Multiple" in err_amb["error"]


def test_await_setup_complete_allows_zero_idle_timeout():
    from freefall.providers.gemini_live import GeminiLiveSession, LiveSessionConfig

    class _FakeWs:
        async def recv(self):
            await asyncio.sleep(0.02)
            return json.dumps({"setupComplete": {}})

    sess = GeminiLiveSession(
        model="gemini-4-live",
        api_key="test-key-only",
        config=LiveSessionConfig(recv_timeout_s=0.0),
    )
    sess._ws = _FakeWs()
    asyncio.run(sess._await_setup_complete())
