import asyncio
from types import SimpleNamespace
from unittest.mock import AsyncMock
import pytest

from freefall.live import ghost_worker as ghost
from freefall.memory.store import MemoryStore


@pytest.mark.parametrize("action", ["invoke", "set_value", "append", "toggle", "select", "scroll"])
def test_ghost_never_calls_foreground_input(tmp_path, action):
    db = MemoryStore(tmp_path / "ghost.db")
    session = SimpleNamespace(memory_store=db, stopping=False, mode="drive", guard_tripped=lambda: False)
    shell = SimpleNamespace(native=AsyncMock(return_value={"ok": True}))
    binding = {"hwnd": 12, "pid": 41, "generation": 2}
    element = {"id": 9, "name": "Title"}
    manifest = {"process": "fixture.exe", "elements": [element], "scroll_panes": [element]}
    plan = {"action": action, "text": "Hello", "id": 9, "percent": 25}
    assert asyncio.run(ghost.step(shell, binding, manifest, plan, session, "Fixture"))
    shell.native.assert_awaited_once()
    args = shell.native.await_args
    assert args.args == ("ghost",) and args.kwargs["op"] == action and args.kwargs["hwnd"] == 12
    db.close()


def test_missing_pattern_pauses_and_closes_pip(monkeypatch):
    calls = []

    async def native(route, **kw):
        op = kw.get("op")
        calls.append(op)
        if route == "status":
            return {"generation": 1}
        if op == "list":
            return {"windows": [{"title": "Test", "hwnd": 4, "pid": 9, "process": "fixture.exe", "recent": True}]}
        if op == "start":
            return {"ok": True, "manifest": {"elements": [], "scroll_panes": []}}
        return {"ok": False}

    s = SimpleNamespace(
        stopping=False,
        mode="drive",
        validate_mode=lambda mode: None,
        guard_tripped=lambda: False,
        label=AsyncMock(),
        emit=AsyncMock(),
    )
    asyncio.run(ghost.run(s, SimpleNamespace(native=native), "Open in fixture"))
    assert calls[-3:] == ["pause", "poll", "close"]
    s.emit.assert_awaited_once_with("say", text=ghost.PAUSE)
    assert not s.ghost_active
