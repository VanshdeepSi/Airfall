"""Teach-by-Demonstration Skill Compiler & Resilient Self-Healing Replayer.

Turns recorded mouse/keyboard demonstrations (captured by Rust `win/recorder.rs`
with UIA metadata + window-relative coordinates) into parameterized reusable
skills stored in `memory.db`, and replays them even when windows move or resize.
"""

from __future__ import annotations

import json
import re
from typing import Any

from ..providers.base import Message


def _render_template(value: str, params: dict[str, str] | None) -> str:
    if not value or not params:
        return value

    def _repl(m: re.Match[str]) -> str:
        key = m.group(1).strip()
        return str(params[key]) if key in params else m.group(0)

    return re.sub(r"\{\{\s*([a-zA-Z0-9_]+)\s*\}\}", _repl, value)


def _auto_param_text(text: str, idx: int) -> tuple[str, dict[str, str]]:
    """Deterministically parameterize variable typed inputs (numbers, queries, filenames)."""
    clean = text.strip()
    if not clean:
        return text, {}
    if clean.isdigit():
        key = "number" if idx == 0 else f"number_{idx}"
        return f"{{{{{key}}}}}", {key: clean}
    if len(clean) >= 3 and any(ch in clean for ch in (" ", ".", "-", "_")):
        key = "query" if idx == 0 else f"text_{idx}"
        return f"{{{{{key}}}}}", {key: clean}
    return text, {}


def _clean_raw_steps(raw_steps: list[dict[str, Any]]) -> list[dict[str, Any]]:
    cleaned: list[dict[str, Any]] = []
    for step in raw_steps:
        if not isinstance(step, dict):
            continue
        act = str(step.get("action") or "").strip().lower()
        if not act:
            continue
        if act == "type" and not str(step.get("text") or ""):
            continue
        if act == "hotkey" and not (step.get("keys") or []):
            continue
        # Deduplicate accidental rapid identical clicks (same UIA id or within 10px & 180ms)
        if cleaned and act == "click" and cleaned[-1].get("action") == "click":
            prev = cleaned[-1]
            same_id = bool(step.get("automation_id")) and step.get("automation_id") == prev.get("automation_id")
            close_xy = abs(float(step.get("x", 0)) - float(prev.get("x", 0))) <= 10 and abs(
                float(step.get("y", 0)) - float(prev.get("y", 0))
            ) <= 10
            dt = abs(int(step.get("t_ms", 0)) - int(prev.get("t_ms", 0)))
            if (same_id or close_xy) and dt <= 180 and dt > 0:
                continue
        cleaned.append(dict(step))
    return cleaned


async def compile_demonstration(
    raw_steps: list[dict[str, Any]],
    *,
    skill_name: str,
    trigger_phrases: list[str] | None = None,
    provider: Any = None,
) -> dict[str, Any]:
    """Clean, parameterize, and compile raw recorded steps into a persistent skill."""
    name = " ".join((skill_name or "Learned Workflow").split())[:120]
    cleaned = _clean_raw_steps(raw_steps)
    app_process = "desktop"
    for s in cleaned:
        p = str(s.get("process") or "").strip().lower()
        if p:
            app_process = p.removesuffix(".exe")
            break

    compiled_steps: list[dict[str, Any]] = []
    default_params: dict[str, str] = {}
    type_idx = 0
    for s in cleaned:
        act = str(s.get("action") or "").lower()
        if act == "type":
            raw_txt = str(s.get("text") or "")
            tmpl, extracted = _auto_param_text(raw_txt, type_idx)
            type_idx += 1
            default_params.update(extracted)
            compiled_steps.append(
                {
                    "action": "type",
                    "text": tmpl,
                    "original_text": raw_txt,
                }
            )
        elif act == "hotkey":
            compiled_steps.append(
                {
                    "action": "hotkey",
                    "keys": [str(k).lower() for k in (s.get("keys") or [])],
                }
            )
        else:
            compiled_steps.append(
                {
                    "action": act,
                    "button": str(s.get("button") or "left"),
                    "modifiers": list(s.get("modifiers") or []),
                    "process": str(s.get("process") or ""),
                    "window_class": str(s.get("window_class") or ""),
                    "automation_id": str(s.get("automation_id") or ""),
                    "name": str(s.get("name") or ""),
                    "control_type": int(s.get("control_type") or 0),
                    "role": str(s.get("role") or ""),
                    "class_name": str(s.get("class_name") or ""),
                    "parent_name": str(s.get("parent_name") or ""),
                    "rel_x": float(s.get("rel_x") or 0.0),
                    "rel_y": float(s.get("rel_y") or 0.0),
                }
            )

    triggers = [t.strip() for t in (trigger_phrases or []) if str(t).strip()]
    if name not in triggers:
        triggers.insert(0, name)

    # Optional fast LLM polish for trigger phrases & clean step metadata (never fails offline)
    if provider is not None and compiled_steps:
        try:
            prompt = (
                f"Skill name: {name}\nApp: {app_process}\n"
                f"Steps: {json.dumps(compiled_steps, ensure_ascii=False)[:1200]}\n"
                'Suggest 3 short natural voice trigger phrases as JSON: {"triggers": ["..."]}.'
            )
            chunks: list[str] = []
            async for tok in provider.stream([Message("user", prompt)], max_tokens=160):
                chunks.append(tok)
            raw = "".join(chunks)
            m = re.search(r"\{.*\}", raw, re.DOTALL)
            if m:
                obj = json.loads(m.group(0))
                if isinstance(obj, dict) and isinstance(obj.get("triggers"), list):
                    for t in obj["triggers"][:4]:
                        ts = " ".join(str(t).split())[:100]
                        if ts and ts.lower() not in {x.lower() for x in triggers}:
                            triggers.append(ts)
        except Exception:
            pass

    return {
        "name": name,
        "app_process": app_process,
        "trigger_phrases": triggers,
        "steps": compiled_steps,
        "default_params": default_params,
    }


def _find_matching_element(manifest: dict[str, Any] | None, step: dict[str, Any]) -> dict[str, Any] | None:
    if not manifest:
        return None
    els = manifest.get("elements") or []
    aid = str(step.get("automation_id") or "").strip().lower()
    name = str(step.get("name") or "").strip().lower()
    ct = int(step.get("control_type") or 0)
    role = str(step.get("role") or "").strip().lower()

    if aid:
        for el in els:
            if str(el.get("automation_id") or "").strip().lower() == aid:
                return el
    if name and (ct or role):
        for el in els:
            en = str(el.get("name") or "").strip().lower()
            ect = int(el.get("control_type") or 0)
            er = str(el.get("role") or "").strip().lower()
            if en == name and ((ct and ect == ct) or (role and er == role)):
                return el
    if name:
        for el in els:
            if str(el.get("name") or "").strip().lower() == name:
                return el
    return None


async def replay_learned_skill(
    agent: Any,
    skill: dict[str, Any],
    *,
    params: dict[str, str] | None = None,
    memory_store: Any = None,
) -> dict[str, Any]:
    """Replay a recorded skill using UIA selectors -> window-relative fallback -> visual self-heal."""
    steps = list(skill.get("steps") or [])
    if not steps:
        return {"ok": False, "error": "skill has no steps"}

    mem = memory_store or getattr(agent, "memory", None)
    healed = False
    healed_steps = [dict(s) for s in steps]
    executed: list[dict[str, Any]] = []

    for idx, step in enumerate(steps):
        if getattr(agent.s, "stopping", False) or (
            hasattr(agent, "_cancel_event") and agent._cancel_event.is_set()
        ):
            return {"ok": False, "cancelled": True, "completed_steps": idx, "error": "cancelled"}

        act = str(step.get("action") or "").lower()
        if act == "type":
            raw_txt = str(step.get("text") or "")
            rendered = _render_template(raw_txt, params)
            if rendered == raw_txt and "{{" in raw_txt and step.get("original_text"):
                rendered = str(step["original_text"])
            res = await agent.tool_type_text(text=rendered)
            executed.append({"step": idx + 1, "action": "type", "ok": bool(res.get("ok")), "via": "type"})
            if not res.get("ok"):
                return {"ok": False, "error": res.get("error"), "step": idx + 1, "executed": executed}
            continue

        if act == "hotkey":
            keys = step.get("keys") or []
            res = await agent.tool_hotkey(keys=keys)
            executed.append({"step": idx + 1, "action": "hotkey", "ok": bool(res.get("ok")), "via": "hotkey"})
            if not res.get("ok"):
                return {"ok": False, "error": res.get("error"), "step": idx + 1, "executed": executed}
            continue

        if act in {"click", "double_click", "right_click", "middle_click"}:
            button = "right" if act == "right_click" else "middle" if act == "middle_click" else str(step.get("button") or "left")
            count = 2 if act == "double_click" else 1
            mods = list(step.get("modifiers") or [])
            manifest = await agent.grounder3.fetch_manifest() if agent.shell.available else None
            match = _find_matching_element(manifest, step)

            if match is not None and agent.shell.available:
                res = await agent.shell.uia_click(
                    int(match["id"]),
                    manifest_id=(manifest or {}).get("manifest_id"),
                    button=button,
                    count=count,
                    modifiers=mods,
                )
                if res.get("ok"):
                    executed.append(
                        {
                            "step": idx + 1,
                            "action": act,
                            "via": "uia-selector",
                            "x": res.get("x"),
                            "y": res.get("y"),
                            "ok": True,
                        }
                    )
                    continue

            # Resilient fallback: window-relative percentage coordinates mapped to CURRENT moved/resized window_rect!
            wrect = (manifest or {}).get("window_rect")
            rx = step.get("rel_x")
            ry = step.get("rel_y")
            if (
                wrect
                and len(wrect) == 4
                and int(wrect[2]) > 10
                and int(wrect[3]) > 10
                and rx is not None
                and ry is not None
                and agent.shell.available
            ):
                wx, wy, ww, wh = (float(wrect[0]), float(wrect[1]), float(wrect[2]), float(wrect[3]))
                phys_x = wx + float(rx) * ww
                phys_y = wy + float(ry) * wh
                res = await agent.shell.input_click(
                    phys_x,
                    phys_y,
                    button=button,
                    count=count,
                    modifiers=mods,
                )
                if res.get("ok"):
                    executed.append(
                        {
                            "step": idx + 1,
                            "action": act,
                            "via": "window-relative",
                            "x": round(phys_x, 1),
                            "y": round(phys_y, 1),
                            "ok": True,
                        }
                    )
                    continue

            # Final fallback: visual re-grounding + automatic selector self-healing in memory.db
            desc = str(step.get("name") or step.get("automation_id") or "").strip()
            if desc:
                res = await agent.tool_click(target=desc, modifiers=mods)
                if res.get("ok"):
                    fresh_m = await agent.grounder3.fetch_manifest() if agent.shell.available else None
                    fresh_el = _find_matching_element(fresh_m, {"name": desc})
                    if fresh_el is not None:
                        healed_steps[idx]["automation_id"] = str(fresh_el.get("automation_id") or "")
                        healed_steps[idx]["name"] = str(fresh_el.get("name") or desc)
                        healed_steps[idx]["control_type"] = int(fresh_el.get("control_type") or 0)
                        fw_r = (fresh_m or {}).get("window_rect")
                        if fw_r and len(fw_r) == 4 and int(fw_r[2]) > 10 and int(fw_r[3]) > 10:
                            healed_steps[idx]["rel_x"] = round(
                                (float(fresh_el["cx"]) - float(fw_r[0])) / float(fw_r[2]), 4
                            )
                            healed_steps[idx]["rel_y"] = round(
                                (float(fresh_el["cy"]) - float(fw_r[1])) / float(fw_r[3]), 4
                            )
                        healed = True
                    executed.append({"step": idx + 1, "action": act, "via": "visual-self-heal", "ok": True})
                    continue

            return {"ok": False, "error": f"could not locate target for skill step {idx + 1}", "executed": executed}

    if mem is not None and skill.get("id"):
        if healed:
            mem.update_learned_skill_steps(int(skill["id"]), healed_steps, increment_runs=True)
        else:
            mem.increment_skill_runs(int(skill["id"]))

    return {
        "ok": True,
        "skill": skill.get("name"),
        "steps_executed": len(executed),
        "healed": healed,
        "executed": executed,
    }


async def replay_learned_skill_standalone(
    session: Any,
    memory_store: Any,
    skill: dict[str, Any],
    *,
    params: dict[str, str] | None = None,
) -> dict[str, Any]:
    """Minimal replay adapter when the Memory drawer Run button is clicked without Live active."""
    from .grounding import Grounder3Tier
    from .shell_client import ShellClient

    shell = ShellClient()

    class _MiniAgent:
        def __init__(self) -> None:
            self.s = session
            self.shell = shell
            self.memory = memory_store
            self.grounder3 = Grounder3Tier(session, shell)

        async def tool_type_text(self, text: str = "") -> dict[str, Any]:
            from ..commands import quote

            await session.live_act([f"type {quote(text)}"])
            return {"ok": True}

        async def tool_hotkey(self, keys: list[str] | tuple[str, ...] = ()) -> dict[str, Any]:
            combo = "+".join(str(k).strip() for k in keys if str(k).strip())
            await session.live_act([f"press {combo}"])
            return {"ok": True}

        async def tool_click(self, target: str = "", modifiers: list[str] | None = None) -> dict[str, Any]:
            return {"ok": False, "error": f"visual re-grounding requires Live mode ({target})"}

    return await replay_learned_skill(_MiniAgent(), skill, params=params, memory_store=memory_store)
