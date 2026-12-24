"""Autonomous multi-step goal loop (`Observe -> Plan -> Act -> Verify`).

Decouples conversational voice (`gemini-4-live`) from reliable 20-step computer execution,
pairing Tier 1 Set-of-Marks UIA, Tier 2 1:1 physical crops, Tier 3 post-click recovery,
Layer 1 AttemptLog retry hard-blocking, and Layer 2 SQLite cross-session memory.
"""

from __future__ import annotations

from .time_machine import transaction
import asyncio
import hashlib
import json
import re
from collections import deque
from typing import Any

from ..providers.base import Message
from ..types import Frame
from .grounding import format_uia_manifest_text, render_som_frame

_DESTRUCTIVE_VERBS = ("delete", "erase", "format", "uninstall", "purchase", "pay ", "checkout", "buy ")
_SEND_VERBS = ("send", "submit", "post", "publish", "reply")


def _extract_json_obj(raw: str) -> dict[str, Any] | None:
    text = (raw or "").strip()
    m = re.search(r"\{.*\}", text, re.DOTALL)
    if not m:
        return None
    try:
        obj = json.loads(m.group(0))
        return obj if isinstance(obj, dict) else None
    except Exception:
        return None


class AutonomousExecutor:
    """Runs compound multi-step goals to completion with mid-flight voice/text steering."""

    def __init__(self, agent, *, memory=None, attempt_log=None, grounder3=None) -> None:
        self.agent = agent
        self.s = agent.s
        self.memory = memory
        self.attempt_log = attempt_log
        self.grounder = grounder3
        self._steering: asyncio.Queue[str] = asyncio.Queue()
        self.active_goal: str | None = None
        self.running: bool = False
        self.current_task: asyncio.Task | None = None
        self._abort = asyncio.Event()
        self._recent_triples: deque[tuple[str, str, str]] = deque(maxlen=3)
        self.milestones: list[dict[str, str]] = []

    def abort(self) -> None:
        self._abort.set()
        if self.current_task is not None and not self.current_task.done():
            self.current_task.cancel()

    @staticmethod
    def _screen_hash(frame: Frame | None, manifest: dict[str, Any] | None) -> str:
        h = hashlib.sha1()
        if frame is not None and frame.jpeg:
            h.update(frame.jpeg[:4096])
            h.update(str(len(frame.jpeg)).encode())
        if manifest:
            h.update(str(manifest.get("title") or "").encode("utf-8", errors="ignore"))
            h.update(str(len(manifest.get("elements") or ())).encode())
        return h.hexdigest()[:12]

    def steer(self, text: str) -> None:
        clean = " ".join((text or "").split())
        if not clean:
            return
        self._steering.put_nowait(clean)
        lower = clean.lower()
        is_correction = any(
            k in lower
            for k in ("wrong", "not that", "no,", "galat", "stop", "don't", "do not", "instead", "clicked the wrong")
        )
        if is_correction and self.attempt_log is not None:
            entry = self.attempt_log.mark_last_rejected(clean)
            async def _safe_undo() -> None:
                try:
                    await self.agent._run_batch(["press escape"])
                except Exception:
                    pass

            try:
                asyncio.get_running_loop().create_task(_safe_undo())
            except Exception:
                pass
            if self.memory is not None and entry is not None:
                try:
                    asyncio.get_running_loop().create_task(
                        self.memory.distill_outcome(
                            app_id=entry.app_id,
                            goal=self.active_goal or "",
                            attempts=list(self.attempt_log.entries),
                            succeeded=False,
                            correction_text=clean,
                            provider=getattr(self.agent, "_fast_vision_provider", lambda: None)(),
                        )
                    )
                except Exception:
                    pass

    async def _set_ticker(self, app_label: str, step_desc: str) -> None:
        prefix = app_label or "Airfall"
        line = f"{prefix} › {step_desc}" if step_desc else prefix
        try:
            await self.s.label(line[:140])
            await self.s.emit("live.activity", who="agent", active=True)
        except Exception:
            pass

    def _planner_provider(self):
        cfg = getattr(self.s, "cfg", None)
        fast = getattr(self.agent, "_fast_vision_provider", lambda: None)()
        if fast is not None:
            return fast
        if getattr(self.agent, "resolver", None) and getattr(self.agent.resolver, "grounder", None):
            return getattr(self.agent.resolver.grounder, "provider", None)
        if cfg is not None and getattr(cfg, "provider", ""):
            try:
                from ..providers import get_provider

                return get_provider(cfg.provider, cfg)
            except Exception:
                pass
        return None

    @transaction
    async def run_goal(self, goal: str, *, max_steps: int = 20) -> dict[str, Any]:
        clean_goal = " ".join((goal or "").split())
        if not clean_goal:
            return {"ok": False, "error": "execute_goal needs a non-empty goal"}
        if blocked := self.agent._guide_refusal("execute_goal"):
            return blocked

        self.active_goal = clean_goal
        self.running = True
        self.current_task = asyncio.current_task()
        self._abort.clear()
        self._recent_triples.clear()
        self.milestones = []
        cap = max(1, min(int(max_steps or 20), 25))
        history: list[str] = []
        last_app = "desktop"
        escalation_hint = ""
        from .skill_compiler import Recorder, match
        trace = Recorder()

        async def paused(reason):
            await self._set_ticker(last_app.title(), "Paused · Check the app or choose Teach")
            return {"ok": False, "error": reason, "paused": True, "steps": step, "history": history}

        def uncertain(result):
            return (not result.get("ok") or result.get("verified") is False
                    or result.get("outcome", "OK") != "OK" or result.get("found") is False)

        step = 0
        try:
            # Learned Skill Fast-Path: replay verified Teach-by-Demonstration skill before LLM loop
            if self.memory is not None:
                init_manifest = await self.grounder.fetch_manifest() if self.grounder is not None else None
                init_app = ((init_manifest or {}).get("process") or "desktop").removesuffix(".exe")
                if hasattr(self.memory, "list_learned_skills"):
                    found = match(self.memory.list_learned_skills(init_app), clean_goal, init_app.lower())
                    if found:
                        from .local_commands import replay
                        return await replay(self.s, *found)
                matched_skill = self.memory.match_learned_skill(init_app, clean_goal)
                if matched_skill and (matched_skill.get("compile_version") or clean_goal.casefold() not in {
                    phrase.casefold() for phrase in [matched_skill["name"], *matched_skill.get("trigger_phrases", [])]
                }):
                    matched_skill = None
                if matched_skill is not None:
                    await self._set_ticker(init_app.title(), f"Running skill: {matched_skill['name']}")
                    from .skills import replay_learned_skill

                    sk_res = await replay_learned_skill(self.agent, matched_skill, memory_store=self.memory)
                    if sk_res.get("ok"):
                        return {
                            "ok": True,
                            "done": True,
                            "via": "learned-skill",
                            "skill": matched_skill["name"],
                            "steps": sk_res.get("steps_executed", 0),
                            "summary": f"Ran learned skill '{matched_skill['name']}'",
                            "history": [f"Skill replay: {matched_skill['name']} ({sk_res.get('steps_executed', 0)} steps)"],
                        }

                    return await paused(sk_res.get("error") or "Skill stopped. Check the app before continuing.")

            planner = self._planner_provider()
            if planner is None:
                return await paused("No vision planner available. You can teach this task locally.")

            for step in range(1, cap + 1):
                if self._abort.is_set() or getattr(self.s, "stopping", False):
                    return {"ok": False, "error": "Stopped by user.", "steps": step - 1, "history": history}
                # Drain any mid-flight steering from the user.
                steering_notes: list[str] = []
                while not self._steering.empty():
                    steering_notes.append(self._steering.get_nowait())

                await self._set_ticker(last_app.title(), "Reading screen...")
                manifest = await self.grounder.fetch_manifest() if self.grounder is not None else None
                app_id = (manifest or {}).get("process") or last_app or "desktop"
                last_app = app_id.removesuffix(".exe") if app_id else "desktop"
                title = (manifest or {}).get("title") or ""
                manifest_id = (manifest or {}).get("manifest_id")

                frame = self.s.ring.newest()
                cur_hash = self._screen_hash(frame, manifest)
                images: list[Frame] = []
                if frame is not None:
                    som_bytes = render_som_frame(frame.jpeg, manifest) if manifest else frame.jpeg
                    images = [Frame(som_bytes, frame.width, frame.height, frame.t, seq=frame.seq)]

                mem_text = self.memory.format_recall_prompt(last_app, clean_goal) if self.memory is not None else ""
                block_text = self.attempt_log.format_constraints(last_app) if self.attempt_log is not None else ""
                manifest_text = format_uia_manifest_text(manifest)
                milestone_text = (
                    "\nMILESTONES:\n"
                    + "\n".join(
                        f"- [{m.get('status', 'pending')}] {m.get('goal', '')} -> expect: {m.get('expected', '')}"
                        for m in self.milestones
                    )
                    + "\n"
                    if self.milestones
                    else ""
                )

                prompt = (
                    f"GOAL: {clean_goal}\n"
                    f"STEP: {step}/{cap} | ACTIVE APP: {app_id} ({title!r})\n"
                    + milestone_text
                    + (f"\nESCALATION REQUIRED: {escalation_hint}\n" if escalation_hint else "")
                    + (f"\n{mem_text}\n" if mem_text else "")
                    + (f"\n{block_text}\n" if block_text else "")
                    + ("\nMID-FLIGHT USER STEERING:\n" + "\n".join(f"- {s}" for s in steering_notes) + "\n" if steering_notes else "")
                    + ("\nPREVIOUS STEPS:\n" + "\n".join(history[-8:]) + "\n" if history else "")
                    + f"\n{manifest_text}\n\n"
                    "Choose the single NEXT atomic action as strict JSON (optionally include `milestones` on step 1):\n"
                    '- {"action":"system_volume","level":35}\n'
                    '- {"action":"window_control","op":"focus","title":"Chrome"}\n'
                    '- {"action":"filesystem_find","query":"report.png","folder_hint":"Downloads"}\n'
                    '- {"action":"handle_file_dialog","file_path":"C:\\\\Users\\\\...\\\\file.png"}\n'
                    '- {"action":"draw_paths","strokes":[[[300,300],[500,300],[500,500],[300,500],[300,300]]],"step_ms":6}\n'
                    '- {"action":"open_url","url":"https://..."}\n'
                    '- {"action":"open_app","name":"Chrome"}\n'
                    '- {"action":"click_element","id":12,"intent":"Voice call","modifiers":[]}\n'
                    '- {"action":"click_text","query":"Rahul","button":"left","occurrence":"unique","modifiers":[]}\n'
                    '- {"action":"type_into_element","id":3,"text":"Rahul","clear_first":true,"press_enter":true}\n'
                    '- {"action":"click_zoom","x":500,"y":500,"target":"Voice call icon"}\n'
                    '- {"action":"hotkey","keys":["ctrl","l"]}\n'
                    '- {"action":"type_text","text":"...","press_enter":true,"expected_context":"Rahul"}\n'
                    '- {"action":"scroll_to_target","goal":"..."}\n'
                    '- {"action":"navigate_to_target","goal":"30th slide"}\n'
                    '- {"action":"wait","ms":500}\n'
                    '- {"action":"done","summary":"Started voice call with Rahul"}\n'
                    '- {"action":"fail","reason":"why blocked"}\n'
                    "Rules: Prefer `click_element` / `type_into_element` using UIA `[id]`, or `click_text` for visible lines/messages. "
                    "Before typing/editing into a conversation, tab, or doc, verify the active window title and top header match the target! "
                    "Match Indian/Hindi/Hinglish names phonetically against visible screen spelling (`Gurprit`=`Gurpreet`, `Harshvardan`=`Harshvardhan`). "
                    "Always prefer Tier 1 OS tools (`system_volume`, `filesystem_find`, `handle_file_dialog`, `window_control`, `draw_paths`) before vision clicks. Never repeat a zero-change action — escalate to UIA Invoke, keyboard shortcuts (`Ctrl+F`, `Ctrl+K`, `Ctrl+L`, `Tab`, `Down+Enter`), or scrolling. Fail gracefully on CAPTCHA/login. Use first/last only if explicitly requested. Fail if a target is ambiguous. Never repeat an uncertain action. Require observable evidence before done."
                )
                escalation_hint = ""

                raw_chunks: list[str] = []
                async for tok in planner.stream(
                    [
                        Message("system", "You are Airfall's autonomous execution brain. Output ONLY one valid JSON action object."),
                        Message("user", prompt),
                    ],
                    images=images,
                    max_tokens=512,
                ):
                    raw_chunks.append(tok)
                raw_reply = "".join(raw_chunks)
                plan = _extract_json_obj(raw_reply)
                if not plan:
                    return await paused("I couldn't interpret the next step.")

                act = str(plan.get("action") or "").strip().lower()
                if isinstance(plan.get("milestones"), list) and not self.milestones:
                    self.milestones = [
                        {
                            "goal": str(m.get("goal") or m)[:120],
                            "expected": str(m.get("expected_postcondition") or m.get("expected") or "")[:120],
                            "status": "pending",
                        }
                        for m in plan["milestones"][:8]
                        if isinstance(m, dict) or isinstance(m, str)
                    ]
                target_sig = str(
                    plan.get("id")
                    or plan.get("query")
                    or plan.get("name")
                    or plan.get("title")
                    or plan.get("file_path")
                    or plan.get("keys")
                    or ""
                )[:80]
                triple = (act, target_sig, cur_hash)
                if act not in ("done", "fail", "wait") and triple in self._recent_triples:
                    escalation_hint = (
                        f"Blocked repeating `{act}` on `{target_sig}` on unchanged screen. "
                        "Try an alternative: (a) UIA Invoke/Focus, (b) keyboard shortcut (Ctrl+F/Ctrl+K/Ctrl+L/Tab/Down+Enter), "
                        "(c) handle_file_dialog if an Open/Save dialog is active, or (d) scroll/re-inspect."
                    )
                    return await paused(escalation_hint)
                self._recent_triples.append(triple)
                if any(type(plan[k]) is not bool for k in ("press_enter", "clear_first") if k in plan):
                    return await paused("Invalid typing options.")
                if act in ("click_element", "type_into_element") and type(plan.get("id")) is not int:
                    return await paused("Missing control identifier.")
                if act == "done":
                    summary = str(plan.get("summary") or clean_goal)
                    if (
                        not self._abort.is_set()
                        and self.memory
                        and getattr(self.s, "mode", "") == "drive"
                        and hasattr(self.memory, "get_learned_skill")
                    ):
                        trace.save(self.memory, clean_goal, last_app)
                    await self._set_ticker(last_app.title(), summary)
                    if self.memory is not None and self.attempt_log is not None:
                        await self.memory.distill_outcome(
                            app_id=last_app,
                            goal=clean_goal,
                            attempts=list(self.attempt_log.entries),
                            succeeded=True,
                            provider=planner,
                        )
                    return {"ok": True, "done": True, "steps": step, "summary": summary, "history": history}

                if act == "fail":
                    reason = str(plan.get("reason") or "planner aborted")
                    await self._set_ticker(last_app.title(), reason)
                    return {"ok": False, "error": reason, "steps": step, "history": history}

                # Local destructive / confirm-before-send check
                intent_desc = str(plan.get("intent") or plan.get("target") or plan.get("text") or "").lower()
                confirm_send = bool(
                    self.memory
                    and self.memory.get_pref("confirm_before_send", "0").strip().lower() in {"1", "true", "yes"}
                )
                needs_confirm = any(v in intent_desc for v in _DESTRUCTIVE_VERBS) or (
                    confirm_send and any(v in intent_desc for v in _SEND_VERBS)
                )
                if needs_confirm and hasattr(self.s, "request"):
                    cid = f"auto_{step}"
                    approved = await self.s.request(
                        cid,
                        "confirm.request",
                        30,
                        confirm_id=cid,
                        cmd_id="execute_goal",
                        summary=f"Allow {act} ({intent_desc[:80]})?",
                        countdown_s=30,
                    )
                    if approved is not True:
                        return {"ok": False, "error": "cancelled by user confirmation", "steps": step, "history": history}

                if act not in ("wait", "open_app", "open_url", "system_volume", "window_control", "filesystem_find", "handle_file_dialog") and (manifest or {}).get("hwnd") and self.agent.shell.available:
                    status = await self.agent.shell.native("status")
                    if status.get("hwnd") != manifest["hwnd"]:
                        return await paused("The active window changed while planning.")
                if act not in ("click_element", "type_into_element", "hotkey", "type_text"):
                    trace.valid = False
                if act == "system_volume":
                    res = await self.agent.tool_system_volume(
                        level=plan.get("level"), delta=plan.get("delta"), mute=plan.get("mute")
                    )
                    if uncertain(res):
                        return await paused(res.get("error") or "Could not adjust system volume")
                    history.append(f"Step {step}: system_volume -> level={res.get('level')} muted={res.get('muted')}")
                    continue
                if act == "window_control":
                    res = await self.agent.tool_window_control(
                        action=str(plan.get("op") or plan.get("window_action") or "focus"),
                        title=str(plan.get("title") or ""),
                    )
                    if uncertain(res):
                        return await paused(res.get("error") or "Could not control window")
                    history.append(f"Step {step}: window_control({plan.get('op')}, {plan.get('title')!r}) -> ok={res.get('ok')}")
                    continue
                if act == "filesystem_find":
                    res = await self.agent.tool_filesystem_find(
                        query=str(plan.get("query") or ""),
                        folder_hint=str(plan.get("folder_hint") or ""),
                    )
                    if not res.get("found"):
                        return await paused(f"File not found for {plan.get('query')!r}")
                    top = (res.get("files") or [{}])[0].get("path", "")
                    history.append(f"Step {step}: filesystem_find({plan.get('query')!r}) -> {top!r}")
                    continue
                if act == "handle_file_dialog":
                    res = await self.agent.tool_handle_file_dialog(file_path=str(plan.get("file_path") or ""))
                    if uncertain(res):
                        return await paused(res.get("error") or "Could not complete file dialog")
                    history.append(f"Step {step}: handle_file_dialog({plan.get('file_path')!r}) -> ok={res.get('ok')}")
                    continue
                if act == "draw_paths":
                    res = await self.agent.tool_draw_paths(
                        strokes=plan.get("strokes") or [],
                        step_ms=int(plan.get("step_ms") or 6),
                        canvas_rect=plan.get("canvas_rect"),
                    )
                    if uncertain(res):
                        return await paused(res.get("error") or "Could not draw paths")
                    history.append(f"Step {step}: draw_paths -> strokes={res.get('strokes')} points={res.get('points')}")
                    continue
                if act == "open_url":
                    res = await self.agent.tool_open_url(url=str(plan.get("url") or ""))
                    if uncertain(res):
                        return await paused(res.get("error") or "Could not open URL")
                    history.append(f"Step {step}: open_url({plan.get('url')!r}) -> ok={res.get('ok')}")
                    continue
                if act == "open_app":
                    name = str(plan.get("name") or "")
                    await self._set_ticker(last_app.title(), f"Focusing window...")
                    res = await self.agent.tool_open_app(name=name)
                    last_app = name or last_app
                    if uncertain(res):
                        return await paused(res.get("error") or res.get("reason") or f"Could not verify {act}")
                    history.append(f"Step {step}: open_app({name!r}) -> ok={res.get('ok')}")
                    continue

                if act == "click_element":
                    eid = int(plan.get("id") or 0)
                    intent = str(plan.get("intent") or f"#{eid}")
                    mods = plan.get("modifiers") or []
                    if self.attempt_log is not None and (blk := self.attempt_log.is_blocked(last_app, element_id=eid)):
                        return await paused(blk)
                    await self._set_ticker(last_app.title(), f"Clicking target...")
                    res = await self.agent.tool_click_element(
                        element_id=eid,
                        manifest_id=manifest_id,
                        intent=intent,
                        modifiers=mods,
                    )
                    trace.observe(plan, manifest, res)
                    if uncertain(res):
                        return await paused(res.get("error") or res.get("reason") or f"Could not verify {act}")
                    history.append(f"Step {step}: click_element(#{eid}, {intent!r}) -> {res.get('outcome', res.get('ok'))}")
                    continue

                if act == "click_text":
                    q = str(plan.get("query") or "")
                    btn = str(plan.get("button") or "left")
                    occ = str(plan.get("occurrence") or "unique")
                    mods = plan.get("modifiers") or []
                    await self._set_ticker(last_app.title(), f"Clicking target...")
                    res = await self.agent.tool_click_text(query=q, button=btn, occurrence=occ, modifiers=mods)
                    if uncertain(res):
                        return await paused(res.get("error") or res.get("reason") or f"Could not verify {act}")
                    history.append(f"Step {step}: click_text({q!r}, button={btn}) -> ok={res.get('ok')}")
                    continue

                if act == "type_into_element":
                    eid = int(plan.get("id") or 0)
                    txt = str(plan.get("text") or "")
                    clr = bool(plan.get("clear_first", False))
                    ent = bool(plan.get("press_enter", False))
                    await self._set_ticker(last_app.title(), "Typing…")
                    res = await self.agent.tool_type_into_element(
                        element_id=eid,
                        text=txt,
                        manifest_id=manifest_id,
                        clear_first=clr,
                        press_enter=ent,
                    )
                    if self.attempt_log is not None:
                        self.attempt_log.record(
                            app_id=last_app,
                            window_title=title,
                            action="type_into_element",
                            element_id=eid,
                            target_label=f"#{eid}",
                            outcome="OK" if res.get("ok") else "ERROR",
                        )
                    trace.observe(plan, manifest, res)
                    if uncertain(res):
                        return await paused(res.get("error") or res.get("reason") or f"Could not verify {act}")
                    history.append(f"Step {step}: type_into_element(#{eid}, {txt[:20]!r}) -> ok={res.get('ok')}")
                    continue

                if act == "click_zoom":
                    tx, ty = plan.get("x"), plan.get("y")
                    t_desc = str(plan.get("target") or "").strip()
                    if not t_desc or not all(type(v) in (int, float) and 0 <= v <= 1000 for v in (tx, ty)):
                        return await paused("Missing or invalid target location.")
                    await self._set_ticker(last_app.title(), f"Clicking {t_desc}")
                    res = await self.agent._click_via_zoom(tx, ty, t_desc, app_id=last_app, pre_manifest=manifest)
                    if uncertain(res):
                        return await paused(res.get("error") or res.get("reason") or f"Could not verify {act}")
                    history.append(f"Step {step}: click_zoom({t_desc!r}) -> ok={res.get('ok')}")
                    continue

                if act == "hotkey":
                    keys = plan.get("keys") or []
                    await self._set_ticker(last_app.title(), "+".join(str(k) for k in keys))
                    res = await self.agent.tool_hotkey(keys=keys)
                    trace.observe(plan, manifest, res)
                    if uncertain(res):
                        return await paused(res.get("error") or res.get("reason") or f"Could not verify {act}")
                    history.append(f"Step {step}: hotkey({keys}) -> ok={res.get('ok')}")
                    continue

                if act == "type_text":
                    txt = str(plan.get("text") or "")
                    ent = bool(plan.get("press_enter", False))
                    exp_ctx = str(plan.get("expected_context") or "").strip()
                    if exp_ctx:
                        ok_ctx, ctx_detail = await self.agent.verify_active_context(exp_ctx)
                        if not ok_ctx:
                            return await paused(f"Check the active window before typing. {ctx_detail}")
                    await self._set_ticker(last_app.title(), "Typing…")
                    res = await self.agent.tool_type_text(text=txt, press_enter=ent)
                    trace.observe(plan, manifest, res)
                    if uncertain(res):
                        return await paused(res.get("error") or res.get("reason") or f"Could not verify {act}")
                    history.append(f"Step {step}: type_text({txt[:20]!r}) -> ok={res.get('ok')}")
                    continue

                if act in {"scroll_to_target", "navigate_to_target"}:
                    sgoal = str(plan.get("goal") or "")
                    sdir = str(plan.get("direction") or "down")
                    await self._set_ticker(last_app.title(), f"Navigating to {sgoal[:24]}")
                    res = await self.agent.tool_navigate_to_target(goal=sgoal, direction=sdir)
                    if uncertain(res):
                        return await paused(res.get("error") or res.get("reason") or f"Could not verify {act}")
                    history.append(f"Step {step}: {act}({sgoal!r}) -> found={res.get('found')} via={res.get('via', '')}")
                    continue

                if act == "wait":
                    ms = max(50, min(int(plan.get("ms") or 400), 3000))
                    try:
                        async with asyncio.timeout(ms / 1000.0):
                            await self._abort.wait()
                        return {"ok": False, "error": "Stopped by user.", "steps": step, "history": history}
                    except TimeoutError:
                        pass
                    history.append(f"Step {step}: wait {ms}ms")
                    continue

                return await paused("Unknown action. Please show me the next step.")

            return {"ok": False, "error": f"reached max autonomous steps ({cap})", "steps": cap, "history": history}
        finally:
            self.running = False
            self.active_goal = None
            if self.current_task is asyncio.current_task():
                self.current_task = None
