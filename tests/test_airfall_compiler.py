import asyncio
import json
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock

import pytest
from freefall.live import skill_compiler as sc
from freefall.memory.store import MemoryStore


@pytest.mark.parametrize(
    ("saved", "request_text"),
    [
        ("Turn on notifications", "Turn off notifications"),
        ("Move files to folder A", "Move files to folder B"),
        ("Draft a reply to Anne", "Draft a reply to Anna"),
        ("Set reminders for weekdays", "Set reminders for weekends"),
        ("Show slide 4", "Show slide five"),
        ("Show slide 4", "Show the fourth page"),
        ("Show slide 4", "Don't show the 4th slide"),
    ],
)
def test_similar_requests_with_different_meanings_do_not_replay(saved, request_text):
    skill = dict(id=1, compile_version=sc.VERSION, app_process="editor", trigger_phrases=[saved])
    assert sc.match([skill], request_text, "editor") is None


@pytest.mark.parametrize(
    ("saved", "request_text"),
    [
        ("Go to slide 4", "Could you take me to slide four?"),
        ("Go to slide 4", "Show me the 4th slide, please!"),
        ("Show page 12", "Open page number twelve"),
        ("Go to tab 2", "Please open the second tab."),
        ("Go to sheet 3", "Airfall, jump to the 3rd sheet"),
    ],
)
def test_spoken_navigation_preserves_target_and_number(saved, request_text):
    skill = dict(id=1, compile_version=sc.VERSION, app_process="editor", trigger_phrases=[saved])
    assert sc.match([skill], request_text, "editor") == (skill, {})
    assert sc.match([skill], request_text, "other") is None
    assert sc.match([skill, dict(skill, id=2)], request_text, "editor") is None


def setup_skill(tmp_path):
    db = MemoryStore(tmp_path / "test.db")
    sid = db.save_learned_skill(
        name="write {{value}}",
        app_process="editor",
        steps=[{"action": "uia_invoke", "automation_id": "old"}, {"action": "type", "text": "{{value}}"}],
    )
    shell = SimpleNamespace(
        available=True,
        native=AsyncMock(return_value={"hwnd": 4, "process": "editor.exe", "generation": 3}),
        uia_click=AsyncMock(return_value={"ok": True}),
    )
    manifest = {
        "manifest_id": 2,
        "hwnd": 4,
        "window_rect": [0, 0, 50, 50],
        "elements": [{"id": 3, "automation_id": "old", "name": "Edit", "control_type": 5}],
    }
    shell.uia_manifest = AsyncMock(return_value={"manifest": manifest})
    brain = SimpleNamespace(raw=AsyncMock(return_value=["type (ok)"]))
    s = SimpleNamespace(
        mode="drive",
        private_capture=False,
        memory_store=db,
        label=AsyncMock(),
        stopping=False,
        brain=Mock(return_value=brain),
        validate_mode=Mock(),
        frames_held=None,
        guard_tripped=lambda: False,
        ring=SimpleNamespace(newest=lambda: object()),
    )
    return s, shell, sid, manifest


def test_zero_provider_and_safe_substitution(tmp_path, monkeypatch):
    s, shell, sid, _ = setup_skill(tmp_path)
    provider = Mock(side_effect=AssertionError("unexpected provider"))
    monkeypatch.setattr("freefall.providers.get_provider", provider)
    sk, params = sc.match(s.memory_store.list_learned_skills(), 'Write "A" {{more}}', "editor")
    res = asyncio.run(sc.execute(s, sk, params, shell))
    assert res["tokens"] == 0 and s.memory_store.get_learned_skill(sid)["zero_token_runs"] == 1
    provider.assert_not_called()
    s.brain.return_value.raw.assert_awaited_once_with(["type " + sc.quote('"A" {{more}}')])
    with pytest.raises(ValueError):
        sc.render({"text": "{{value}}"}, {"value": "a\npress return"})
    s.memory_store.close()


def test_single_step_repair(tmp_path, monkeypatch):
    s, shell, sid, manifest = setup_skill(tmp_path)
    manifest["elements"][0]["automation_id"] = "new"
    ask = AsyncMock(return_value={"id": 3})
    monkeypatch.setattr(sc, "ask", ask)
    skill = s.memory_store.get_learned_skill(sid)
    assert asyncio.run(sc.execute(s, skill, {"value": "ok"}, shell))["healed"]
    ask.assert_awaited_once()
    shell.uia_click.assert_awaited_once()
    updated = s.memory_store.get_learned_skill(sid)
    assert updated["last_healed_at"] and updated["zero_token_runs"] == 0
    assert json.loads(updated["compiled_ir_json"])[0]["automation_id"] == "new"
    s.memory_store.close()


def test_reject_unknown_code_and_invalid_rect():
    for row in ({"action": "shell"}, {"action": "click", "rel_x": 3, "rel_y": 0}):
        with pytest.raises(ValueError):
            sc.compile_steps([row])


def test_heal_does_not_follow_focus_or_patch_wrong_window(tmp_path, monkeypatch):
    s, shell, sid, manifest = setup_skill(tmp_path)
    manifest["elements"][0]["automation_id"] = "new"
    shell.uia_manifest.side_effect = [{"manifest": manifest}, {"manifest": {**manifest, "hwnd": 8}}]
    monkeypatch.setattr(sc, "ask", AsyncMock(return_value={"id": 3}))
    skill = s.memory_store.get_learned_skill(sid)
    with pytest.raises(ValueError):
        asyncio.run(sc.execute(s, skill, {"value": "ok"}, shell))
    shell.uia_click.assert_not_awaited()
    assert s.memory_store.get_learned_skill(sid)["compiled_ir_json"] == skill["compiled_ir_json"]
    s.memory_store.close()


def test_stop_before_mutation_disarms_replay(tmp_path):
    s, shell, sid, _ = setup_skill(tmp_path)
    skill = s.memory_store.get_learned_skill(sid)
    state = shell.native.return_value
    shell.native.side_effect = [state, state, {**state, "generation": 4}]
    with pytest.raises(asyncio.CancelledError):
        asyncio.run(sc.execute(s, skill, {"value": "test"}, shell))
    shell.uia_click.assert_not_awaited()
    assert not s.memory_store.get_learned_skill(sid)["zero_token_runs"]
    s.memory_store.close()
