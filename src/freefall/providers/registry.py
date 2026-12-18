"""Unified Multi-LLM Bring-Your-Own-Key (BYOK) registry, key auto-detection,
verification, and model discovery for Airfall.

Providers supported:
- gemini     (AIza...)     -> Native Gemini 4 Live + Vision/Action
- openai     (sk-...)      -> Native OpenAI Realtime + Vision/Action
- anthropic  (sk-ant-...)  -> Anthropic Messages + Local Voice Bridge
- openrouter (sk-or-...)   -> OpenRouter (openrouter/free default) + Local Voice Bridge
- ollama     (no key)      -> Local Ollama / OpenAI-compatible + Local Voice Bridge
"""

from __future__ import annotations

import asyncio
from dataclasses import dataclass
import time
from typing import Any, AsyncIterator, Protocol, Sequence

import httpx

from ..config import Config, DEFAULT_BASE_URLS
from ..redact import redact
from .base import Frame, Message, Provider, ProviderError, ToolSpec

PROVIDER_CATALOG: dict[str, dict[str, Any]] = {
    "gemini": {
        "label": "Google Gemini",
        "key_env": "GEMINI_API_KEY",
        "requires_key": True,
        "voice_mode": "native_realtime",
        "default_model": "gemini-4-hydrogen",
        "fast_model": "gemini-4-hydrogen",
        "live_model": "gemini-live:gemini-4-live",
        "models": [
            "gemini-4-hydrogen",
            "gemini-4-neon",
            "gemini-4-carbon",
            "gemini-3-flash-preview",
        ],
        "live_models": [
            "gemini-live:gemini-4-live",
            "gemini-live:gemini-live-1",
            "gemini-live:gemini-2.5-flash-native-audio-preview-12-2025",
        ],
        "voices": ["Kore", "Puck", "Charon", "Fenrir", "Aoede", "Leda", "Orus", "Zephyr"],
        "base_url": DEFAULT_BASE_URLS["gemini"],
    },
    "openai": {
        "label": "OpenAI",
        "key_env": "OPENAI_API_KEY",
        "requires_key": True,
        "voice_mode": "native_realtime",
        "default_model": "gpt-6.1-terra",
        "fast_model": "gpt-6.1-terra",
        "live_model": "openai-realtime:gpt-realtime-2.1",
        "models": [
            "gpt-6.1-terra",
            "gpt-6.2-sol",
            "gpt-6-luna",
        ],
        "live_models": [
            "openai-realtime:gpt-realtime-2.1",
            "openai-realtime:gpt-realtime-2.1-mini",
        ],
        "voices": ["Marin", "Cedar", "Alloy", "Ash", "Ballad", "Coral", "Echo", "Sage", "Shimmer", "Verse"],
        "base_url": DEFAULT_BASE_URLS["openai"],
    },
    "anthropic": {
        "label": "Anthropic Claude",
        "key_env": "ANTHROPIC_API_KEY",
        "requires_key": True,
        "voice_mode": "local_bridge",
        "default_model": "claude-haiku-5-5",
        "fast_model": "claude-haiku-5-5",
        "live_model": "bridge:anthropic:claude-haiku-5-5",
        "models": [
            "claude-haiku-5-5",
            "claude-sonnet-5-5",
            "claude-opus-5-5",
        ],
        "live_models": ["bridge:anthropic:claude-haiku-5-5"],
        "voices": ["Windows Default"],
        "base_url": DEFAULT_BASE_URLS["anthropic"],
    },
    "openrouter": {
        "label": "OpenRouter",
        "key_env": "OPENROUTER_API_KEY",
        "requires_key": True,
        "voice_mode": "local_bridge",
        "default_model": "openrouter/free",
        "fast_model": "openrouter/free",
        "live_model": "bridge:openrouter:openrouter/free",
        "models": [
            "openrouter/free",
            "google/gemini-2.5-flash",
            "anthropic/claude-haiku-4.5",
            "openai/gpt-5-mini",
        ],
        "live_models": ["bridge:openrouter:openrouter/free"],
        "voices": ["Windows Default"],
        "base_url": DEFAULT_BASE_URLS["openrouter"],
    },
    "ollama": {
        "label": "Local Ollama / Compatible",
        "key_env": "",
        "requires_key": False,
        "voice_mode": "local_bridge",
        "default_model": "llama3.2-vision",
        "fast_model": "llama3.2-vision",
        "live_model": "bridge:ollama:llama3.2-vision",
        "models": [
            "llama3.2-vision",
            "qwen2.5vl:7b",
            "llava:latest",
        ],
        "live_models": ["bridge:ollama:llama3.2-vision"],
        "voices": ["Windows Default"],
        "base_url": DEFAULT_BASE_URLS["ollama"],
    },
}


def detect_provider_from_key(raw_key: str) -> tuple[str, str] | None:
    """Auto-detect provider kind and DPAPI key env name from an API key prefix."""
    k = (raw_key or "").strip()
    if not k:
        return None
    if k.startswith("AIza"):
        return "gemini", "GEMINI_API_KEY"
    if k.startswith("sk-ant-"):
        return "anthropic", "ANTHROPIC_API_KEY"
    if k.startswith("sk-or-"):
        return "openrouter", "OPENROUTER_API_KEY"
    if k.startswith("sk-"):
        return "openai", "OPENAI_API_KEY"
    return None


def provider_defaults_for(vendor: str, model_override: str | None = None, base_url: str | None = None) -> dict[str, Any]:
    """Return canonical Airfall planner/fast/decider/live/voice defaults for `vendor`."""
    v = (vendor or "gemini").strip().lower()
    if v in {"claude"}:
        v = "anthropic"
    elif v in {"local", "openai-compatible", "lmstudio"}:
        v = "ollama"
    cat = PROVIDER_CATALOG.get(v, PROVIDER_CATALOG["gemini"])
    model = (model_override or "").strip() or cat["default_model"]
    fast_model = model if v in {"openrouter", "ollama"} else cat["fast_model"]
    spec_prefix = "ollama" if v == "ollama" else v
    planner_spec = f"{spec_prefix}:{model}"
    fast_spec = f"{spec_prefix}:{fast_model}"
    decider = "local" if v == "ollama" else ("openai:gpt-6-luna" if v == "openai" else f"structured:{planner_spec}")
    if cat["voice_mode"] == "native_realtime":
        live_provider = cat["live_model"]
    else:
        live_provider = f"bridge:{planner_spec}"
    return {
        "vendor": v,
        "label": cat["label"],
        "key_env": cat["key_env"],
        "requires_key": cat["requires_key"],
        "voice_mode": cat["voice_mode"],
        "provider": planner_spec,
        "fast_provider": fast_spec,
        "decider": decider,
        "live_provider": live_provider,
        "live_voice": cat["voices"][0],
        "models": list(cat["models"]),
        "live_models": list(cat["live_models"]),
        "voices": list(cat["voices"]),
        "base_url": (base_url or "").strip() or cat["base_url"],
    }


class LLMProvider(Protocol):
    """Unified Multi-LLM adapter interface exposing chat streaming, vision planning, model listing & key verification."""

    vendor: str
    model: str

    async def stream_chat(
        self,
        messages: list[Message],
        *,
        images: Sequence[Frame] = (),
        tools: Sequence[ToolSpec] = (),
        max_tokens: int = 800,
    ) -> AsyncIterator[str]: ...

    async def plan_with_vision(
        self,
        messages: list[Message],
        *,
        images: Sequence[Frame],
        tools: Sequence[ToolSpec] = (),
        max_tokens: int = 800,
    ) -> str: ...

    async def list_models(self) -> list[str]: ...

    async def verify_key(self) -> dict[str, Any]: ...


class ProviderAdapter:
    """Wraps any `freefall.providers.Provider` into the uniform `LLMProvider` contract."""

    def __init__(self, spec: str, config: Config | None = None) -> None:
        from . import get_provider

        self.config = config or Config()
        self.spec = spec
        self.inner: Provider = get_provider(spec, self.config)
        parts = spec.split(":", 1)
        self.vendor = parts[0].strip().lower()
        self.model = parts[1].strip() if len(parts) > 1 else ""

    async def stream_chat(
        self,
        messages: list[Message],
        *,
        images: Sequence[Frame] = (),
        tools: Sequence[ToolSpec] = (),
        max_tokens: int = 800,
    ) -> AsyncIterator[str]:
        async for tok in self.inner.stream(messages, images=images, tools=tools, max_tokens=max_tokens):
            yield tok

    async def plan_with_vision(
        self,
        messages: list[Message],
        *,
        images: Sequence[Frame],
        tools: Sequence[ToolSpec] = (),
        max_tokens: int = 800,
    ) -> str:
        chunks: list[str] = []
        async for tok in self.inner.stream(messages, images=images, tools=tools, max_tokens=max_tokens):
            chunks.append(tok)
        return "".join(chunks)

    async def list_models(self) -> list[str]:
        return await list_provider_models(
            self.vendor,
            api_key=self.config.api_key(self.vendor),
            base_url=self.config.base_url(self.vendor),
        )

    async def verify_key(self) -> dict[str, Any]:
        return await verify_provider_key(
            self.vendor,
            api_key=self.config.api_key(self.vendor),
            config=self.config,
            base_url=self.config.base_url(self.vendor),
        )


def _ollama_root(base_url: str) -> str:
    clean = (base_url or DEFAULT_BASE_URLS["ollama"]).strip().rstrip("/")
    if clean.endswith("/v1"):
        clean = clean[:-3]
    return clean.rstrip("/")


async def list_provider_models(
    vendor: str,
    *,
    api_key: str | None = None,
    base_url: str | None = None,
) -> list[str]:
    """Query live provider models with safe curated fallbacks."""
    v = (vendor or "gemini").strip().lower()
    if v in {"local", "openai-compatible", "lmstudio"}:
        v = "ollama"
    cat = PROVIDER_CATALOG.get(v, PROVIDER_CATALOG["gemini"])
    defaults = list(cat["models"])
    url = (base_url or "").strip().rstrip("/") or cat["base_url"]

    try:
        async with asyncio.timeout(5.0):
            async with httpx.AsyncClient() as hc:
                if v == "ollama":
                    root = _ollama_root(url)
                    try:
                        r = await hc.get(f"{root}/api/tags")
                        if r.status_code == 200:
                            names = [str(m.get("name") or "").strip() for m in (r.json().get("models") or [])]
                            names = [n for n in names if n]
                            if names:
                                return names
                    except Exception:
                        pass
                    r2 = await hc.get(f"{root}/v1/models")
                    if r2.status_code == 200:
                        names = [str(m.get("id") or "").strip() for m in (r2.json().get("data") or [])]
                        names = [n for n in names if n]
                        if names:
                            return names
                    return defaults

                if v == "openrouter":
                    headers = {"Authorization": f"Bearer {api_key}"} if api_key else {}
                    r = await hc.get(f"{url}/models", headers=headers)
                    if r.status_code == 200:
                        ids = [str(m.get("id") or "").strip() for m in (r.json().get("data") or []) if m.get("id")]
                        merged = ["openrouter/free"] + [m for m in defaults if m != "openrouter/free"]
                        for mid in ids:
                            if mid not in merged and len(merged) < 60:
                                merged.append(mid)
                        return merged
                    return defaults

                if v == "openai" and api_key:
                    r = await hc.get(f"{url}/models", headers={"Authorization": f"Bearer {api_key}"})
                    if r.status_code == 200:
                        live_ids = {str(m.get("id") or "").strip() for m in (r.json().get("data") or [])}
                        ordered = [m for m in defaults if m in live_ids] or list(defaults)
                        for extra in sorted(live_ids):
                            if extra.startswith(("gpt-", "o3", "o4")) and "realtime" not in extra and "audio" not in extra and extra not in ordered and len(ordered) < 25:
                                ordered.append(extra)
                        return ordered

                if v == "anthropic" and api_key:
                    r = await hc.get(
                        f"{url}/models",
                        headers={"x-api-key": api_key, "anthropic-version": "2023-06-01"},
                    )
                    if r.status_code == 200:
                        ids = [str(m.get("id") or "").strip() for m in (r.json().get("data") or []) if m.get("id")]
                        merged = list(defaults)
                        for mid in ids:
                            if mid not in merged:
                                merged.append(mid)
                        return merged
    except Exception:
        pass
    return defaults


async def verify_provider_key(
    vendor: str,
    *,
    api_key: str | None = None,
    config: Config | None = None,
    base_url: str | None = None,
) -> dict[str, Any]:
    """Verify credentials / local daemon reachability for any supported provider."""
    cfg = config or Config()
    raw_v = (vendor or "").strip().lower()
    if raw_v in {"", "auto"}:
        detected = detect_provider_from_key(api_key or "")
        if detected is None:
            return {"ok": False, "error": "Could not detect provider from key prefix — select a provider manually."}
        raw_v, _ = detected
    if raw_v in {"claude"}:
        raw_v = "anthropic"
    elif raw_v in {"local", "openai-compatible", "lmstudio"}:
        raw_v = "ollama"

    cat = PROVIDER_CATALOG.get(raw_v)
    if cat is None:
        return {"ok": False, "error": f"Unknown provider {raw_v!r}"}

    eff_url = (base_url or "").strip().rstrip("/") or (cfg.base_url(raw_v) or cat["base_url"])

    if raw_v == "gemini":
        key = (api_key or cfg.api_key("gemini") or "").strip()
        if not key:
            return {"ok": False, "error": "Enter a Gemini API key first."}
        from .gemini_live import DEFAULT_BASE_URL, GeminiLiveSession, LiveSessionConfig

        g_url = eff_url or DEFAULT_BASE_URL
        live_model = (getattr(cfg, "live_provider", None) or "gemini-live:gemini-4-live").split(":", 1)[-1].removeprefix("models/")

        async def _check_live() -> tuple[bool, str | None]:
            lcfg = LiveSessionConfig(
                response_modalities=("AUDIO",),
                output_audio_transcription=False,
                input_audio_transcription=False,
                enable_context_compression=False,
                enable_session_resumption=False,
                max_reconnects=0,
                recv_timeout_s=5.0,
            )
            sess = GeminiLiveSession(model=live_model, api_key=key, base_url=g_url, config=lcfg)
            try:
                async with asyncio.timeout(5.5):
                    async with sess:
                        return True, None
            except Exception as exc:
                return False, redact(f"{exc}", (key,))[:180]

        async def _probe_rest(model_name: str) -> tuple[str, bool, float]:
            t0 = time.perf_counter()
            try:
                async with asyncio.timeout(2.2):
                    async with httpx.AsyncClient() as hc:
                        resp = await hc.post(
                            f"{g_url}/models/{model_name}:generateContent",
                            headers={"x-goog-api-key": key},
                            json={
                                "contents": [{"role": "user", "parts": [{"text": "ok"}]}],
                                "generationConfig": {"maxOutputTokens": 4},
                            },
                        )
                        return model_name, resp.status_code == 200, time.perf_counter() - t0
            except Exception:
                return model_name, False, 99.0

        (live_ok, live_err), r_hydro, r_neon, r_g3 = await asyncio.gather(
            _check_live(),
            _probe_rest("gemini-4-hydrogen"),
            _probe_rest("gemini-4-neon"),
            _probe_rest("gemini-3-flash-preview"),
        )
        failed_models = [f"gemini:{m}" for m, ok, _ in (r_hydro, r_neon, r_g3) if not ok]
        if not live_ok:
            msg = live_err or "Invalid API key — check Google AI Studio"
            if any(tok in msg.lower() for tok in ("api key", "1008", "401", "403")):
                msg = "Invalid API key — check Google AI Studio"
            return {"ok": False, "vendor": "gemini", "error": msg, "cooldown_models": failed_models}

        best_rest = next((f"gemini:{m}" for m, ok, _ in (r_hydro, r_neon, r_g3) if ok), "gemini:gemini-4-hydrogen")
        best_model = best_rest.split(":", 1)[1]
        defs = provider_defaults_for("gemini", best_model, g_url)
        return {
            "ok": True,
            "vendor": "gemini",
            "voice_mode": "native_realtime",
            "live_ok": True,
            "rest_ok": best_rest is not None,
            "recommended_provider": best_rest,
            "fast_provider": "gemini:gemini-4-hydrogen",
            "decider": f"structured:{best_rest}",
            "live_provider": defs["live_provider"],
            "models": defs["models"],
            "voices": defs["voices"],
            "failed_models": failed_models,
            "message": "Gemini API key verified — ready to use.",
        }

    if raw_v == "openai":
        key = (api_key or cfg.api_key("openai") or "").strip()
        if not key:
            return {"ok": False, "error": "Enter an OpenAI API key first."}
        try:
            async with asyncio.timeout(6.0):
                async with httpx.AsyncClient() as hc:
                    resp = await hc.get(f"{eff_url}/models", headers={"Authorization": f"Bearer {key}"})
                    if resp.status_code in (401, 403):
                        return {"ok": False, "vendor": "openai", "error": "Invalid OpenAI API key — check platform.openai.com"}
                    if not resp.is_success:
                        return {"ok": False, "vendor": "openai", "error": f"OpenAI HTTP {resp.status_code}"}
        except Exception as exc:
            return {"ok": False, "vendor": "openai", "error": redact(f"OpenAI connection failed: {exc}", (key,))[:180]}
        models = await list_provider_models("openai", api_key=key, base_url=eff_url)
        defs = provider_defaults_for("openai", models[0] if models else "gpt-6.1-terra", eff_url)
        return {
            "ok": True,
            "vendor": "openai",
            "voice_mode": "native_realtime",
            "live_ok": True,
            "rest_ok": True,
            "recommended_provider": defs["provider"],
            "fast_provider": defs["fast_provider"],
            "decider": defs["decider"],
            "live_provider": defs["live_provider"],
            "models": models,
            "voices": defs["voices"],
            "message": "OpenAI key verified — Realtime & vision ready.",
        }

    if raw_v == "anthropic":
        key = (api_key or cfg.api_key("anthropic") or "").strip()
        if not key:
            return {"ok": False, "error": "Enter an Anthropic API key first."}
        hdrs = {"x-api-key": key, "anthropic-version": "2023-06-01"}
        try:
            async with asyncio.timeout(6.0):
                async with httpx.AsyncClient() as hc:
                    resp = await hc.get(f"{eff_url}/models", headers=hdrs)
                    if resp.status_code in (401, 403):
                        return {"ok": False, "vendor": "anthropic", "error": "Invalid Anthropic API key — check console.anthropic.com"}
                    if resp.status_code == 404:
                        ping = await hc.post(
                            f"{eff_url}/messages",
                            headers={**hdrs, "content-type": "application/json"},
                            json={"model": "claude-haiku-5-5", "max_tokens": 1, "messages": [{"role": "user", "content": "hi"}]},
                        )
                        if ping.status_code in (401, 403):
                            return {"ok": False, "vendor": "anthropic", "error": "Invalid Anthropic API key"}
                    elif not resp.is_success:
                        return {"ok": False, "vendor": "anthropic", "error": f"Anthropic HTTP {resp.status_code}"}
        except Exception as exc:
            return {"ok": False, "vendor": "anthropic", "error": redact(f"Anthropic check failed: {exc}", (key,))[:180]}
        models = await list_provider_models("anthropic", api_key=key, base_url=eff_url)
        defs = provider_defaults_for("anthropic", models[0] if models else "claude-haiku-5-5", eff_url)
        return {
            "ok": True,
            "vendor": "anthropic",
            "voice_mode": "local_bridge",
            "live_ok": False,
            "rest_ok": True,
            "recommended_provider": defs["provider"],
            "fast_provider": defs["fast_provider"],
            "decider": defs["decider"],
            "live_provider": defs["live_provider"],
            "models": models,
            "voices": defs["voices"],
            "message": "Anthropic key verified — Claude ready (Local Voice Bridge active).",
        }

    if raw_v == "openrouter":
        key = (api_key or cfg.api_key("openrouter") or "").strip()
        if not key:
            return {"ok": False, "error": "Enter an OpenRouter API key first."}
        try:
            async with asyncio.timeout(6.0):
                async with httpx.AsyncClient() as hc:
                    resp = await hc.get(f"{eff_url}/key", headers={"Authorization": f"Bearer {key}"})
                    if resp.status_code in (401, 403):
                        return {"ok": False, "vendor": "openrouter", "error": "Invalid OpenRouter API key — check openrouter.ai/keys"}
                    if not resp.is_success:
                        return {"ok": False, "vendor": "openrouter", "error": f"OpenRouter HTTP {resp.status_code}"}
        except Exception as exc:
            return {"ok": False, "vendor": "openrouter", "error": redact(f"OpenRouter check failed: {exc}", (key,))[:180]}
        models = await list_provider_models("openrouter", api_key=key, base_url=eff_url)
        defs = provider_defaults_for("openrouter", "openrouter/free", eff_url)
        return {
            "ok": True,
            "vendor": "openrouter",
            "voice_mode": "local_bridge",
            "live_ok": False,
            "rest_ok": True,
            "recommended_provider": defs["provider"],
            "fast_provider": defs["fast_provider"],
            "decider": defs["decider"],
            "live_provider": defs["live_provider"],
            "models": models,
            "voices": defs["voices"],
            "message": "OpenRouter key verified — openrouter/free & Local Voice Bridge ready.",
        }

    # Local Ollama / OpenAI-compatible (zero API key required)
    root = _ollama_root(eff_url)
    try:
        async with asyncio.timeout(3.5):
            async with httpx.AsyncClient() as hc:
                models: list[str] = []
                ok_conn = False
                try:
                    r_tags = await hc.get(f"{root}/api/tags")
                    if r_tags.status_code == 200:
                        ok_conn = True
                        models = [str(m.get("name") or "").strip() for m in (r_tags.json().get("models") or []) if m.get("name")]
                except Exception:
                    pass
                if not ok_conn:
                    r_mod = await hc.get(f"{root}/v1/models")
                    if r_mod.status_code == 200:
                        ok_conn = True
                        models = [str(m.get("id") or "").strip() for m in (r_mod.json().get("data") or []) if m.get("id")]
                if not ok_conn:
                    return {
                        "ok": False,
                        "vendor": "ollama",
                        "error": f"Local model server not reachable at {eff_url} — start Ollama or LM Studio first.",
                    }
    except Exception:
        return {
            "ok": False,
            "vendor": "ollama",
            "error": f"Local model server not reachable at {eff_url} — start Ollama and retry.",
        }
    picked = models[0] if models else "llama3.2-vision"
    defs = provider_defaults_for("ollama", picked, eff_url)
    return {
        "ok": True,
        "vendor": "ollama",
        "voice_mode": "local_bridge",
        "live_ok": False,
        "rest_ok": True,
        "recommended_provider": defs["provider"],
        "fast_provider": defs["fast_provider"],
        "decider": defs["decider"],
        "live_provider": defs["live_provider"],
        "models": models or defs["models"],
        "voices": defs["voices"],
        "message": f"Local Ollama connected ({len(models)} models found) — 100% offline.",
    }
