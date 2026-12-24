import asyncio
import sqlite3
from unittest.mock import AsyncMock
from freefall.live import xray


def test_xray_batches_and_caches_by_language_and_text(tmp_path, monkeypatch):
    line = {"text": "Hola", "rect": [-34, 50, 20, 10]}
    raw = [line, line, {**line, "rect": [20, 8, 60, 20]}]
    ask = AsyncMock(return_value=["Hello"])
    monkeypatch.setattr(xray, "ask", ask)
    for _ in range(2):
        db = sqlite3.connect(tmp_path / "memory.db")
        result = asyncio.run(xray.translate(None, db, raw, "English"))
        assert len(result) == 2 and result[0] == {**line, "text": "Hello"}
        db.close()
    ask.assert_awaited_once()


def test_physical_trail_and_command_forms():
    assert xray.TRANSLATE.fullmatch("Turn on X-Ray translate to English")[1] == "English"
    assert xray.TRANSLATE.fullmatch("Translate this window in place")
    steps = xray.markers(
        ["Export", "Save"],
        {"elements": [{"x": -200, "y": 110, "w": 120, "h": 54, "name": "Export"}]},
        [{"text": "Save", "rect": [8, 9, 100, 60]}],
    )
    assert steps[0] == {"rect": [-200, 110, 120, 54], "text": "1/2 · Click Export"}
    assert steps[1]["rect"] == [8, 9, 100, 60]
