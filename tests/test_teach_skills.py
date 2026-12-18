"""Unit tests for Teach-by-Demonstration skill compilation, replay, self-healing, and .airfall round-trip."""

from __future__ import annotations

import asyncio
from types import SimpleNamespace

from freefall.live.skills import compile_demonstration, replay_learned_skill
from freefall.memory import MemoryStore


def test_compile_demonstration_cleans_duplicates_and_parameterizes():
    raw_steps = [
        {
            "action": "click",
            "t_ms": 100,
            "x": 300,
            "y": 200,
            "process": "POWERPNT.EXE",
            "automation_id": "btnSearch",
            "name": "Find",
            "control_type": 50000,
            "rel_x": 0.25,
            "rel_y": 0.15,
        },
        # Accidental duplicate rapid click within 180ms & 10px
        {
            "action": "click",
            "t_ms": 220,
            "x": 303,
            "y": 202,
            "process": "POWERPNT.EXE",
            "automation_id": "btnSearch",
            "name": "Find",
            "control_type": 50000,
            "rel_x": 0.25,
            "rel_y": 0.15,
        },
        {"action": "type", "t_ms": 400, "text": "30"},
        {"action": "type", "t_ms": 700, "text": "quarterly report.pdf"},
        {"action": "hotkey", "t_ms": 950, "keys": ["Ctrl", "G"]},
    ]

    compiled = asyncio.run(compile_demonstration(raw_steps, skill_name="Open Slide Report"))
    assert compiled["name"] == "Open Slide Report"
    assert compiled["app_process"] == "powerpnt"
    assert len(compiled["steps"]) == 4  # duplicate click dropped
    assert compiled["steps"][1]["text"] == "{{number}}"
    assert compiled["steps"][2]["text"] == "{{text_1}}"
    assert compiled["steps"][3] == {"action": "hotkey", "keys": ["ctrl", "g"]}
    assert compiled["default_params"] == {"number": "30", "text_1": "quarterly report.pdf"}


def test_replay_handles_moved_resized_window_and_self_heals(tmp_path):
    async def run():
        store = MemoryStore(tmp_path / "memory.db")
        sid = store.save_learned_skill(
            name="Jump And Type",
            app_process="demoapp",
            trigger_phrases=["jump and type"],
            steps=[
                {
                    "action": "click",
                    "button": "left",
                    "automation_id": "oldBtnId",
                    "name": "Target Button",
                    "control_type": 50000,
                    "rel_x": 0.5,
                    "rel_y": 0.25,
                },
                {"action": "type", "text": "{{number}}"},
                {"action": "hotkey", "keys": ["return"]},
            ],
        )
        skill = store.get_learned_skill(sid)
        assert skill is not None

        # 1. Window moved from (0,0,1000,800) to (400,150,800,600), and UIA selector missing -> rel_x/rel_y fallback
        input_clicks: list[tuple[float, float]] = []
        typed: list[str] = []
        hotkeys: list[list[str]] = []

        class _ShellRel:
            available = True

            async def uia_click(self, *a, **k):
                return {"ok": False}

            async def input_click(self, x, y, **k):
                input_clicks.append((x, y))
                return {"ok": True}

        moved_manifest = {
            "manifest_id": 1,
            "window_rect": [400, 150, 800, 600],
            "elements": [],
        }

        class _AgentRel:
            def __init__(self):
                self.s = SimpleNamespace(stopping=False)
                self._cancel_event = asyncio.Event()
                self.shell = _ShellRel()
                self.grounder3 = SimpleNamespace(fetch_manifest=lambda: asyncio.sleep(0, result=moved_manifest))

            async def tool_type_text(self, text=""):
                typed.append(text)
                return {"ok": True}

            async def tool_hotkey(self, keys=()):
                hotkeys.append(list(keys))
                return {"ok": True}

        res1 = await replay_learned_skill(_AgentRel(), skill, params={"number": "45"}, memory_store=store)
        assert res1["ok"] and res1["steps_executed"] == 3 and res1["healed"] is False
        # Exact moved+resized coords: 400 + 0.5*800 = 800, 150 + 0.25*600 = 300
        assert input_clicks == [(800.0, 300.0)]
        assert typed == ["45"]
        assert hotkeys == [["return"]]
        assert store.get_learned_skill(sid)["verified_runs"] == 1

        # 2. Selector changed & rel fallback fails -> visual self-heal updates steps_json in memory.db
        class _ShellHeal:
            available = True

            async def uia_click(self, *a, **k):
                return {"ok": False}

            async def input_click(self, *a, **k):
                return {"ok": False}

        healed_manifest = {
            "manifest_id": 2,
            "window_rect": [200, 100, 1000, 500],
            "elements": [{"id": 88, "automation_id": "newBtnId", "name": "Target Button", "control_type": 50000, "cx": 450, "cy": 350}],
        }

        class _AgentHeal:
            def __init__(self):
                self.s = SimpleNamespace(stopping=False)
                self._cancel_event = asyncio.Event()
                self.shell = _ShellHeal()
                self.grounder3 = SimpleNamespace(fetch_manifest=lambda: asyncio.sleep(0, result=healed_manifest))

            async def tool_click(self, target="", modifiers=None):
                return {"ok": True}

            async def tool_type_text(self, text=""):
                return {"ok": True}

            async def tool_hotkey(self, keys=()):
                return {"ok": True}

        res2 = await replay_learned_skill(_AgentHeal(), skill, params={"number": "12"}, memory_store=store)
        assert res2["ok"] and res2["healed"] is True
        updated = store.get_learned_skill(sid)
        assert updated["steps"][0]["automation_id"] == "newBtnId"
        assert updated["steps"][0]["rel_x"] == 0.25  # (450-200)/1000
        assert updated["steps"][0]["rel_y"] == 0.5   # (350-100)/500
        assert updated["verified_runs"] == 2
        store.close()

    asyncio.run(run())


def test_airfall_skill_export_delete_import_roundtrip(tmp_path):
    store = MemoryStore(tmp_path / "memory.db")
    sid = store.save_learned_skill(
        name="Export Deck PDF",
        app_process="powerpnt",
        trigger_phrases=["export deck pdf", "save slides as pdf"],
        steps=[{"action": "hotkey", "keys": ["ctrl", "shift", "s"]}, {"action": "type", "text": "{{query}}"}],
    )
    exported = store.export_skill_airfall(sid)
    assert exported["filename"] == "export-deck-pdf.airfall"
    raw_json = exported["json"]

    assert store.delete_learned_skill(sid) is True
    assert store.list_learned_skills() == []

    imported = store.import_skill_airfall(raw_json)
    assert imported["name"] == "Export Deck PDF"
    assert imported["app_process"] == "powerpnt"
    assert len(imported["steps"]) == 2
    assert store.match_learned_skill("powerpnt", "please save slides as pdf") is not None
    store.close()
