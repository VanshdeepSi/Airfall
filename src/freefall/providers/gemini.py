"""Google Gemini `streamGenerateContent` (SSE) over httpx."""

from __future__ import annotations

import asyncio
import re
from typing import AsyncIterator, Sequence

from ..redact import redact_provider_text
from ._http import sse_json
from .base import Frame, Message, ProviderError, StreamTiming, ToolSpec

DEFAULT_FAST_MODEL = "gemini-4-hydrogen"
HIGH_INTELLIGENCE_MODELS = ("gemini-4-neon", "gemini-4-carbon")
LIVE_MODEL = "gemini-4-live"
GEMINI_4_MODELS = (DEFAULT_FAST_MODEL, *HIGH_INTELLIGENCE_MODELS, LIVE_MODEL)
VALID_THINKING_LEVELS = ("low", "medium", "high")
_BILLING_MARKERS = (
    "billing",
    "credit",
    "paid",
    "tier",
    "quota",
    "permission_denied",
    "failed_precondition",
    "resource_exhausted",
    "http 402",
    "http 403",
    "not enabled",
    "free tier",
)


def normalize_thinking_level(level: str | None, *, default: str = "low") -> str:
    raw = (level or "").strip().lower()
    if raw in VALID_THINKING_LEVELS:
        return raw
    return default


def format_gemini_billing_error(message: str, model: str) -> str:
    """Clarify billing/tier errors for paid Gemini 4 planners without silent fallback."""
    clean_model = (model or "").removeprefix("models/")
    if clean_model not in HIGH_INTELLIGENCE_MODELS:
        return message
    lower = (message or "").lower()
    if any(marker in lower for marker in _BILLING_MARKERS):
        if "gemini-4-hydrogen" in lower:
            return message
        return (
            f"Billing/tier error for {clean_model}: {message}. "
            f"{clean_model} requires a paid or AI Pro credit-backed Gemini API key. "
            f"Switch Fast/Planner model to {DEFAULT_FAST_MODEL} in Settings or enable billing."
        )
    return message


def default_thinking(model: str, level: str | None = "low") -> dict | None:
    """Thinking configuration for a Gemini control or planning loop.

    Gemini 2.x Flash takes `thinkingBudget: 0`; Gemini 3.x Flash (except 3.8)
    uses `thinkingLevel: minimal`; Gemini 4 models and `gemini-3.8-flash`
    reject `minimal` and support `low` / `medium` / `high` (`low` default).
    Gemini 2/3 Pro models keep defaults.
    """
    m = re.search(r"gemini-(\d+)(?:\.(\d+))?", model)
    major = int(m.group(1)) if m else 2
    minor = int(m.group(2)) if m and m.group(2) is not None else 0
    if major >= 4:
        if any(tag in model for tag in ("live", "image", "tts", "embedding", "decision")):
            return None
        return {"thinkingLevel": normalize_thinking_level(level)}
    if "flash" not in model:
        return None
    if major < 3:
        return {"thinkingBudget": 0}
    if major == 3 and minor >= 8:
        return {"thinkingLevel": "low"}
    return {"thinkingLevel": "minimal"}


def build_payload(messages: list[Message], images: Sequence[Frame], max_tokens: int, thinking: dict | None) -> dict:
    system = "\n\n".join(m.content for m in messages if m.role == "system")
    contents: list[dict] = []
    for m in messages:
        if m.role == "system":
            continue
        role = "model" if m.role == "assistant" else "user"
        contents.append({"role": role, "parts": [{"text": m.content}]})
    if images:
        if not contents or contents[-1]["role"] != "user":
            contents.append({"role": "user", "parts": []})
        parts = [{"inline_data": {"mime_type": f.mime, "data": f.b64()}} for f in images]
        contents[-1]["parts"] = parts + contents[-1]["parts"]
    gen: dict = {"maxOutputTokens": max_tokens, "temperature": 0.2}
    if thinking:
        gen["thinkingConfig"] = dict(thinking)
    payload: dict = {"contents": contents, "generationConfig": gen}
    if system:
        payload["systemInstruction"] = {"parts": [{"text": system}]}
    return payload


def _drop_thinking_for_retry(payload: dict, exc: ProviderError) -> bool:
    """Retry a bad request once, reusing the frames encoded for this turn."""
    # Only the prefix comes from the HTTP status. The error body or an SSE
    # error on a successful response can also mention "HTTP 400".
    if not str(exc).startswith("HTTP 400 from "):
        return False
    return payload["generationConfig"].pop("thinkingConfig", None) is not None


class GeminiProvider:
    supports_images = True
    supports_audio_in = True  # via inline audio parts; the MVP streams text only
    # Gemini writes points on a 0-1000 grid whatever the prompt asks; the brain
    # converts them to the frame's pixels (commands.grid_to_frame).
    coordinate_space = "norm1000"

    def __init__(
        self,
        model: str,
        api_key: str | None,
        base_url: str,
        thinking: dict | None | str = "auto",
        *,
        thinking_level: str | None = None,
    ):
        self.model = model.removeprefix("models/")
        self.name = f"gemini:{self.model}"
        self._key = api_key
        self.base_url = base_url
        # Flash models think by default; for a control loop latency matters more.
        if thinking == "auto":
            self.thinking = default_thinking(self.model, thinking_level or "low")
        else:
            self.thinking = thinking
        self.timing = StreamTiming()

    async def reference(self, messages: list[Message], video: str = "") -> tuple[str, list[str]]:
        """One explicit lookup. Never attach the live screen, tools for acting, or conversation history."""
        from urllib.parse import urlsplit

        from ._http import client

        if not self._key:
            raise ProviderError("Missing Gemini key")
        payload = build_payload(messages, (), 2048, self.thinking)
        if video:
            payload["contents"][-1]["parts"].insert(0, {"fileData": {"fileUri": video}})
        else:
            payload["tools"] = [{"google_search": {}}]
        response = await client(self.base_url).post(
            f"{self.base_url}/models/{self.model}:generateContent",
            headers={"x-goog-api-key": self._key}, json=payload, timeout=55,
        )
        if response.status_code != 200:
            raise ProviderError(f"Reference request failed ({response.status_code})")
        candidate = response.json()["candidates"][0]
        if candidate.get("finishReason") != "STOP":
            raise ProviderError("Incomplete reference response")
        answer = "".join(
            p.get("text", "") for p in candidate["content"]["parts"] if not p.get("thought")
        ).strip()
        sources = [video] if video else []
        for chunk in candidate.get("groundingMetadata", {}).get("groundingChunks", []):
            uri = chunk.get("web", {}).get("uri", "")
            if (uri.startswith("https://") and urlsplit(uri).hostname and not any(c.isspace() for c in uri)
                    and uri not in sources and len(uri) <= 2048):
                sources.append(uri)
        if not answer or not sources:
            raise ProviderError("Missing reference evidence")
        return answer, sources[:3]

    async def stream(
        self,
        messages: list[Message],
        *,
        images: Sequence[Frame] = (),
        tools: Sequence[ToolSpec] = (),
        max_tokens: int = 800,
    ) -> AsyncIterator[str]:
        if not self._key:
            raise ProviderError("no Gemini API key (set GEMINI_API_KEY)")
        url = f"{self.base_url}/models/{self.model}:streamGenerateContent?alt=sse"
        headers = {"x-goog-api-key": self._key, "content-type": "application/json"}
        self.timing = StreamTiming()
        payload = build_payload(messages, images, max_tokens, self.thinking)
        retried = False
        while True:
            yielded = False
            stream_it = sse_json(
                url, headers=headers, payload=payload, timing=self.timing, base_url=self.base_url
            )
            try:
                first_timeout = 2.0 if self.model.startswith("gemini-4") else 4.5
                try:
                    if first_timeout is not None:
                        async with asyncio.timeout(first_timeout):
                            first_ev = await anext(stream_it)
                    else:
                        first_ev = await anext(stream_it)
                except StopAsyncIteration:
                    first_ev = None

                async def _iter_events():
                    if first_ev is not None:
                        yield first_ev
                    async for item in stream_it:
                        yield item

                async for ev in _iter_events():
                    if "error" in ev:
                        err = ev["error"] if isinstance(ev["error"], dict) else {}
                        status = err.get("status", "unknown")
                        detail = redact_provider_text(str(err.get("message") or ""))[:200]
                        raise ProviderError(f"Gemini error: {status}" + (f": {detail}" if detail else ""))
                    for cand in ev.get("candidates", []):
                        for part in cand.get("content", {}).get("parts", []):
                            text = part.get("text")
                            if text and not part.get("thought"):
                                self.timing.mark_token()
                                # Any output rules out retrying the first request.
                                # Only a nonblank reply confirms the fallback.
                                if not yielded:
                                    yielded = not retried or not text.isspace()
                                yield text
                    usage = ev.get("usageMetadata")
                    if usage:
                        self.timing.input_tokens = usage.get("promptTokenCount")
                        self.timing.output_tokens = usage.get("candidatesTokenCount")
            except ProviderError as exc:
                if not yielded and _drop_thinking_for_retry(payload, exc):
                    retried = True
                    self.timing = StreamTiming()
                    continue
                low = str(exc).lower()
                if "api key" in low or "api_key" in low or "unauthenticated" in low:
                    raise ProviderError("Invalid API key — check Google AI Studio and save a valid key.") from exc
                msg = format_gemini_billing_error(str(exc), self.model)
                if msg != str(exc):
                    raise ProviderError(msg) from exc
                raise
            except Exception as exc:
                if type(exc).__name__ in {"ReadTimeout", "ConnectTimeout", "TimeoutException", "TimeoutError"}:
                    raise ProviderError(
                        f"{self.model} timed out waiting for Gemini API. Switching to Live fallback."
                    ) from exc
                raise
            finally:
                aclose = getattr(stream_it, "aclose", None)
                if aclose is not None:
                    try:
                        await aclose()
                    except Exception:
                        pass
            if retried and yielded:
                self.thinking = None
            self.timing.mark_done()
            return


def create(model: str, config) -> GeminiProvider:
    level = getattr(config, "thinking_level", None) or "low"
    return GeminiProvider(model, config.api_key("gemini"), config.base_url("gemini"), thinking_level=level)
