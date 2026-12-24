import asyncio
from unittest.mock import AsyncMock

import pytest

from freefall.live.time_machine import TransactionCheckpoint, journals


class Desktop:
    def __init__(self):
        self.calls = []

    async def native(self, route, **args):
        if route == "status":
            return {"generation": 7}
        self.calls.append(args)
        return {"ok": True}


@pytest.mark.parametrize("op", ["rename", "move", "overwrite", "create", "delete"])
def test_scoped_file_undo(tmp_path, op):
    root = tmp_path / "rewind"
    a, b, c = (tmp_path / name for name in ["src", "dest", "untouched"])
    c.write_text("user")
    if op != "create":
        a.write_bytes(b"original")
    if op == "move":
        b.write_bytes(b"earlier")
    tx = TransactionCheckpoint(root, "fixture", [a, b])
    with pytest.raises(ValueError):
        tx.mutate("delete", c)
    tx.mutate(op, a, b if op in ("rename", "move") else None, b"written")
    loaded = TransactionCheckpoint.load(journals(root)[0])
    assert asyncio.run(loaded.rollback(Desktop(), 7, AsyncMock())) == 1
    assert not a.exists() if op == "create" else a.read_bytes() == b"original"
    assert b.read_bytes() == b"earlier" if op == "move" else not b.exists()
    assert c.read_text() == "user" and not journals(root)


def test_native_restoration_order_and_geometry(tmp_path):
    shell = Desktop()
    window = {"hwnd": 7, "started": 50, "rect": [-600, 10, 0, 400], "show": 3}
    tx = TransactionCheckpoint(tmp_path, "editor")
    tx.native_change(
        {"window": window, "clipboard": "old"}, {"window": {**window, "show": 1}, "clipboard": "new"}, True
    )
    asyncio.run(tx.rollback(shell, 7, AsyncMock()))
    assert [e["op"] for e in shell.calls] == ["clipboard", "edit", "window"]
    assert shell.calls[0]["before"] == "old"
    assert shell.calls[2]["before"] == window


def test_conflict_and_retention(tmp_path):
    p = tmp_path / "owned"
    tx = TransactionCheckpoint(tmp_path / "undo", "new", [p])
    tx.mutate("create", p, content=b"first")
    p.write_bytes(b"user edits")
    with pytest.raises(ValueError):
        asyncio.run(tx.rollback(Desktop(), 7, AsyncMock()))
    assert p.read_bytes() == b"user edits"
    for n in range(21):
        TransactionCheckpoint(tmp_path / "undo", str(n)).save()
    assert len(journals(tmp_path / "undo")) == 20
