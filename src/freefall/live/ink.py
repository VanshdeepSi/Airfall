"""Typed overlay options for voice. Preserve the legacy batch path for plain strokes."""

import re


def duration_ms(seconds, default=18_000):
    if seconds is None:
        return default
    if seconds == 0:
        return 0
    return round(min(86_400, max(0.1, float(seconds))) * 1000)


async def styled(session, shape, seconds, color, label, identifier, fill="hollow", **params):
    if identifier:
        params["id"] = re.sub(r"[^A-Za-z0-9_-]", "", identifier)[:24]
    params.update(label=label, unit="pixels", fill={"solid": 1, "translucent": 0.24}.get(fill, 0))
    await session.emit("ink.draw", shape=shape, params=params, color=color, ttl_ms=duration_ms(seconds))
    return {"ok": True, "rendered": shape}
