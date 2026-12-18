"""Unit tests for Multi-LLM BYOK routing, key auto-detection, provider tool-call streaming,
verification checks, and Local Voice Bridge (`VoiceBridgeBackend`) cancellation.
"""

from __future__ import annotations

import asyncio
import json
import struct
import time
from types import SimpleNamespace
from unittest.mock import patch

import httpx
import pytest

from freefall.config import Config
from freefall.live import LIVE_VENDORS, make_backend
from freefall.live.bridge import VoiceBridgeBackend, _parse_tool_line
from freefall.live.openai import OPENAI_REALTIME_VOICES, OpenAIRealtimeBackend, resolve_openai_voice
from freefall.providers import anthropic as p_anthropic
from freefall.providers import openai_compatible as p_compat
from freefall.providers import openai_responses as p_resp
from freefall.providers import openrouter as p_openrouter
from freefall.providers.base import Frame, Message, ToolSpec
from freefall.providers.registry import (
    PROVIDER_CATALOG,
    detect_provider_from_key,
    list_provider_models,
    provider_defaults_for,
    verify_provider_key,
)


def _sample_tool() -> ToolSpec:
    return ToolSpec(
        name="click_element",
        description="Click a UIA element by ID.",
        parameters={"type": "object", "properties": {"id": {"type": "integer"}}, "required": ["id"]},
    )


def _speech_pcm16(duration_s: float = 0.25, amp: int = 4500, rate: int = 16000) -> bytes:
    n = int(rate * duration_s)
    # 200Hz square wave with clean energy above EnergyVAD threshold
    samples = [amp if (i // 40) % 2 == 0 else -amp for i in range(n)]
    return struct.pack(f"<{n}h", *samples)


def _silence_pcm16(duration_s: float = 1.1, rate: int = 16000) -> bytes:
    n = int(rate * duration_s)
    return b"\x00\x00" * n


def test_key_prefix_auto_detection():
    assert detect_provider_from_key("AIzaSyFakeExampleKey12345") == ("gemini", "GEMINI_API_KEY")
    assert detect_provider_from_key("  sk-ant-api03-example  ") == ("anthropic", "ANTHROPIC_API_KEY")
    assert detect_provider_from_key("sk-or-v1-example") == ("openrouter", "OPENROUTER_API_KEY")
    assert detect_provider_from_key("sk-proj-example123") == ("openai", "OPENAI_API_KEY")
    assert detect_provider_from_key("sk-example123") == ("openai", "OPENAI_API_KEY")
    assert detect_provider_from_key("") is None
    assert detect_provider_from_key("random-non-key") is None


def test_provider_defaults_matrix():
    gem = provider_defaults_for("gemini")
    assert gem["voice_mode"] == "native_realtime"
    assert gem["provider"] == "gemini:gemini-4-hydrogen"
    assert gem["live_provider"] == "gemini-live:gemini-4-live"
    assert gem["decider"] == "structured:gemini:gemini-4-hydrogen"

    oai = provider_defaults_for("openai")
    assert oai["voice_mode"] == "native_realtime"
    assert oai["provider"] == "openai:gpt-6.1-terra"
    assert oai["live_provider"] == "openai-realtime:gpt-realtime-2.1"
    assert oai["live_voice"] == "Marin"

    cl = provider_defaults_for("anthropic")
    assert cl["voice_mode"] == "local_bridge"
    assert cl["provider"] == "anthropic:claude-haiku-5-5"
    assert cl["live_provider"] == "bridge:anthropic:claude-haiku-5-5"
    assert cl["decider"] == "structured:anthropic:claude-haiku-5-5"

    orr = provider_defaults_for("openrouter")
    assert orr["voice_mode"] == "local_bridge"
    assert orr["provider"] == "openrouter:openrouter/free"
    assert orr["live_provider"] == "bridge:openrouter:openrouter/free"
    assert orr["decider"] == "structured:openrouter:openrouter/free"

    ol = provider_defaults_for("ollama", model_override="qwen2.5vl:7b")
    assert ol["voice_mode"] == "local_bridge"
    assert ol["requires_key"] is False
    assert ol["provider"] == "ollama:qwen2.5vl:7b"
    assert ol["live_provider"] == "bridge:ollama:qwen2.5vl:7b"
    assert ol["decider"] == "local"


def test_openai_realtime_voice_and_abort():
    assert "Marin" in OPENAI_REALTIME_VOICES and "Cedar" in OPENAI_REALTIME_VOICES
    assert resolve_openai_voice("Cedar") == "cedar"
    assert resolve_openai_voice("nonexistent") == "marin"

    be = OpenAIRealtimeBackend("gpt-realtime-2.1", api_key="sk-test", speak=True, voice="Cedar")
    upd = be.session_update("Sys", [_sample_tool()])
    assert upd["session"]["audio"]["output"]["voice"] == "cedar"
    assert upd["session"]["tools"][0]["name"] == "click_element"
    be.abort()
    assert be._aborted is True


def test_anthropic_and_openrouter_and_ollama_payloads():
    msgs = [Message("system", "Sys"), Message("user", "Click button 3")]
    tools = [_sample_tool()]

    anth_payload = p_anthropic.build_payload("claude-haiku-5-5", msgs, [], 400, tools=tools)
    assert anth_payload["tools"][0]["name"] == "click_element"
    assert "input_schema" in anth_payload["tools"][0]

    or_prov = p_openrouter.OpenRouterProvider("openrouter/free", api_key="sk-or-test", base_url="https://openrouter.ai/api/v1")
    or_payload = or_prov.payload(msgs, [], 400, tools=tools)
    assert or_prov.headers()["x-title"] == "Airfall"
    assert "reasoning" not in or_payload
    assert or_payload["tools"][0]["function"]["name"] == "click_element"

    ol_payload = p_compat.build_payload("llama3.2-vision", msgs, [], 400, tools=tools)
    assert ol_payload["tools"][0]["function"]["name"] == "click_element"

    # Also test OpenAIResponses builds `tools` & parses `response.output_item.done` function_call
    captured_body: dict = {}

    class _MockResp:
        status_code = 200
        is_success = True

        async def aiter_lines(self):
            yield 'data: {"type":"response.output_text.delta","delta":"Opening"}'
            yield 'data: {"type":"response.output_item.done","item":{"type":"function_call","call_id":"call_9","name":"click_element","arguments":"{\\"id\\": 2}"}}'
            yield "data: [DONE]"

    class _MockStreamCM:
        async def __aenter__(self):
            return _MockResp()

        async def __aexit__(self, *args):
            return False

    class _MockClient:
        def __init__(self, *a, **kw):
            pass

        async def __aenter__(self):
            return self

        async def __aexit__(self, *a):
            return False

        def stream(self, method, url, *, headers=None, json=None):
            captured_body.update(json or {})
            return _MockStreamCM()

    async def _check_resp():
        oai_resp = p_resp.OpenAIResponses("gpt-6.1-terra", api_key="sk-fake")
        with patch.object(p_resp.httpx, "AsyncClient", _MockClient):
            out = "".join([c async for c in oai_resp.stream(msgs, tools=tools)])
        assert captured_body["tools"][0]["name"] == "click_element"
        tool_lines = [ln for ln in out.splitlines() if _parse_tool_line(ln)]
        assert _parse_tool_line(tool_lines[0]) == ("click_element", "call_9", {"id": 2})

    asyncio.run(_check_resp())


def test_anthropic_and_compat_streaming_tool_calls():
    async def _run():
        async def _fake_anth_sse(*args, **kwargs):
            yield {"type": "message_start", "message": {"usage": {"input_tokens": 10}}}
            yield {"type": "content_block_start", "content_block": {"type": "text", "text": ""}}
            yield {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "Checking."}}
            yield {"type": "content_block_stop"}
            yield {"type": "content_block_start", "content_block": {"type": "tool_use", "id": "tc_1", "name": "click_element"}}
            yield {"type": "content_block_delta", "delta": {"type": "input_json_delta", "partial_json": '{"id": 4}'}}
            yield {"type": "content_block_stop"}
            yield {"type": "message_delta", "usage": {"output_tokens": 5}}
            yield {"type": "message_stop"}

        prov = p_anthropic.AnthropicProvider("claude-haiku-5-5", api_key="sk-ant-fake", base_url="https://api.anthropic.com/v1")
        with patch.object(p_anthropic, "sse_json", _fake_anth_sse):
            out = "".join([c async for c in prov.stream([Message("user", "hi")], tools=[_sample_tool()])])
        assert "Checking." in out
        tool_lines = [ln for ln in out.splitlines() if _parse_tool_line(ln)]
        assert len(tool_lines) == 1
        assert _parse_tool_line(tool_lines[0]) == ("click_element", "tc_1", {"id": 4})

        async def _fake_compat_sse(*args, **kwargs):
            yield {"choices": [{"delta": {"content": "On it."}, "finish_reason": None}]}
            yield {"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "c1", "function": {"name": "click_element", "arguments": '{"id":'}}]}, "finish_reason": None}]}
            yield {"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": " 7}"}}]}, "finish_reason": "tool_calls"}]}

        compat = p_compat.OpenAICompatibleProvider("llama3.2-vision", api_key=None, base_url="http://localhost:11434/v1")
        with patch.object(p_compat, "sse_json", _fake_compat_sse):
            out2 = "".join([c async for c in compat.stream([Message("user", "hi")], tools=[_sample_tool()])])
        tool_lines2 = [ln for ln in out2.splitlines() if _parse_tool_line(ln)]
        assert _parse_tool_line(tool_lines2[0]) == ("click_element", "c1", {"id": 7})

    asyncio.run(_run())


def test_verify_provider_keys_and_ollama_listing():
    async def _run():
        def _mock_handler(req: httpx.Request) -> httpx.Response:
            u = str(req.url)
            if u == "https://api.openai.com/v1/models":
                return httpx.Response(200, json={"data": [{"id": "gpt-6.1-terra"}, {"id": "gpt-6.2-sol"}]})
            if u == "https://api.anthropic.com/v1/models":
                return httpx.Response(401, json={"error": "bad"})
            if u == "https://openrouter.ai/api/v1/key":
                return httpx.Response(200, json={"data": {"label": "free"}})
            if u == "https://openrouter.ai/api/v1/models":
                return httpx.Response(200, json={"data": [{"id": "openrouter/free"}, {"id": "meta-llama/llama-4"}]})
            if u == "http://localhost:11434/api/tags":
                return httpx.Response(200, json={"models": [{"name": "llama3.2-vision"}, {"name": "qwen2.5vl:7b"}]})
            return httpx.Response(404)

        transport = httpx.MockTransport(_mock_handler)
        real_async_client = httpx.AsyncClient

        def _patched_client(*args, **kwargs):
            kwargs["transport"] = transport
            return real_async_client(*args, **kwargs)

        with patch("freefall.providers.registry.httpx.AsyncClient", side_effect=_patched_client):
            r_oai = await verify_provider_key("auto", api_key="sk-proj-fake")
            assert r_oai["ok"] is True and r_oai["vendor"] == "openai" and r_oai["voice_mode"] == "native_realtime"

            r_bad_anth = await verify_provider_key("auto", api_key="sk-ant-secret123")
            assert r_bad_anth["ok"] is False and "sk-ant-secret123" not in r_bad_anth["error"]

            r_or = await verify_provider_key("openrouter", api_key="sk-or-fake")
            assert r_or["ok"] is True and r_or["recommended_provider"] == "openrouter:openrouter/free"
            assert "openrouter/free" in r_or["models"]

            r_ol = await verify_provider_key("ollama", base_url="http://localhost:11434/v1")
            assert r_ol["ok"] is True and r_ol["models"] == ["llama3.2-vision", "qwen2.5vl:7b"]

    asyncio.run(_run())


def test_voice_bridge_vad_tool_flow_and_fast_abort(monkeypatch):
    assert "bridge" in LIVE_VENDORS
    monkeypatch.setenv("OPENROUTER_API_KEY", "sk-or-test")
    cfg = Config(provider="openrouter:openrouter/free", live_provider="bridge:openrouter:openrouter/free")

    calls_seen: list[list[Message]] = []

    class _FakeStreamProvider:
        async def stream(self, messages, *, images=(), tools=(), max_tokens=800):
            calls_seen.append(messages)
            if len(calls_seen) == 1:
                yield json.dumps({"tool": "click_element", "id": "b1", "args": {"id": 5}}) + "\n"
            else:
                yield "Clicked button five."

    async def _fake_stt(wav: bytes) -> str:
        assert wav.startswith(b"RIFF")
        return "click submit"

    async def _run():
        backend = VoiceBridgeBackend(
            "openrouter:openrouter/free",
            config=cfg,
            silence_ms=400,
            transcribe_fn=_fake_stt,
        )
        await backend.connect("System prompt", [_sample_tool()])
        backend._provider = _FakeStreamProvider()

        await backend.send_audio(_speech_pcm16(0.25), 16000)
        await backend.send_audio(_silence_pcm16(0.55), 16000)

        seen_events: list[str] = []

        async def _drain():
            async for ev in backend.events():
                seen_events.append(ev.kind)
                if ev.kind == "tool_call":
                    assert ev.name == "click_element" and ev.args == {"id": 5}
                    await backend.send_tool_result(ev.call_id, ev.name, {"ok": True})
                elif ev.kind == "turn_complete":
                    break

        async with asyncio.timeout(5.0):
            await _drain()

        assert "activity" in seen_events
        assert "transcript_in" in seen_events
        assert "tool_call" in seen_events
        assert "transcript_out" in seen_events
        assert "turn_complete" in seen_events

        t0 = time.perf_counter()
        backend.abort()
        elapsed_ms = (time.perf_counter() - t0) * 1000.0
        assert elapsed_ms < 50.0
        tail = [ev.kind async for ev in backend.events()]
        assert tail == ["closed"]

    asyncio.run(_run())


def test_session_control_switch_vendor_ollama_and_abort(monkeypatch):
    from freefall.server.session import MissingKey, Session

    monkeypatch.delenv("FREEFALL_OLLAMA_BASE_URL", raising=False)
    monkeypatch.delenv("OLLAMA_BASE_URL", raising=False)

    async def _run():
        cfg = Config()
        s = Session(cfg)
        s.owner = True
        r_or = await s.call("switch_vendor", vendor="openrouter")
        assert r_or["voice_mode"] == "local_bridge"
        r_ol = await s.call("switch_vendor", vendor="ollama", base_url="http://localhost:11434/v1")
        assert r_ol["vendor"] == "ollama" and r_ol["requires_key"] is False
        s.require_key(s.cfg.provider)  # No key required for local Ollama
        r_gem = await s.call("switch_vendor", vendor="gemini")
        assert r_gem["live_provider"] == "gemini-live:gemini-4-live"
        try:
            if not cfg.api_key("gemini"):
                s.require_key("gemini:gemini-4-hydrogen")
        except MissingKey:
            pass
        ar = await s.call("abort_all")
        assert ar["ok"] is True

    try:
        asyncio.run(_run())
    finally:
        monkeypatch.undo()
        import os

        os.environ.pop("FREEFALL_OLLAMA_BASE_URL", None)
        os.environ.pop("OLLAMA_BASE_URL", None)
