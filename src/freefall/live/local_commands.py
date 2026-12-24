"""Run desktop commands as tracked jobs, leaving the WebSocket reader free for Stop and replies."""

import asyncio

from .shell_client import ShellClient
from . import skill_compiler as skills


async def replay(s, skill, params):
    try:
        await s.label("Compiled skill · 0 tokens")
        result = await skills.execute(s, skill, params or {})
        await s.emit("say", text="Skill repaired and saved" if result["healed"] else "Compiled skill · 0 tokens")
        return result
    except Exception as exc:
        message = str(exc) if isinstance(exc, ValueError) else f"Skill paused ({type(exc).__name__})"
        await s.emit("error", code="skill", message=message[:160])
        return {"ok": False, "error": message}
    finally:
        await s.label("Listening")


def launch(s, coro):
    if s.turn_busy():
        coro.close()
        raise ValueError("Stop the current task first")
    s.job = asyncio.create_task(coro)
    return s.job


async def route(s, text):
    from ..audio.utterance import is_exit
    from . import os_tools, reference

    shell = ShellClient()
    if is_exit(text):
        await s.stop()
        await s.emit("say", text="Closing Airfall.")
        if shell.available:
            await shell.shutdown_app()
        return True
    if shell.available and getattr(s, "owner", True) and (vol_cmd := os_tools.parse_fast_volume_command(text)):
        res = await shell.system_volume(**vol_cmd)
        if res.get("ok"):
            status = "Muted" if res.get("muted") else f"Volume {res.get('level')}%"
            await s.emit("say", text=status)
            await s.label(status)
            return True
    if request := reference.parse(text):
        if not reference.allowed(s):
            await s.emit("say", text="Reference tools paused while sharing is restricted.")
        else:
            launch(s, reference.run(s, shell, *request))
        return True
    if not shell.available or not getattr(s, "owner", True) or s.guard_tripped() or s.private_capture or s.stopping:
        return False
    from . import xray

    if await xray.route(s, text, shell):
        return True
    from .time_machine import REWIND, FILE, command
    from . import ghost_worker

    if not REWIND.fullmatch(text) and await ghost_worker.route(s, text, shell):
        return True
    if REWIND.fullmatch(text) or FILE.fullmatch(text):
        if s.mode != "drive" or not s.consent:
            await s.emit("say", text="Choose Drive to use Rewind or file commands.")
            return True
        launch(s, command(s, text, shell))
        return True
    if s.mode != "drive" or not s.consent:
        return False
    items = s.memory_store.list_learned_skills()
    if not items:
        return False
    status = await shell.native("status")
    app = (status.get("process") or "").lower().removesuffix(".exe")
    found = skills.match(items, text, app)
    if not found:
        return False
    launch(s, replay(s, *found))
    return True
