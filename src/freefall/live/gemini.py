"""Gemini Live backend for the always-on session (default: gemini-4-live).

Audio and video go in through `realtimeInput`, function calls come back as
`toolCall` and are answered with `toolResponse`. Built on
`providers.gemini_live.GeminiLiveSession`, which handles the 1 fps video cap,
context window compression (past the 2-minute audio+video cap) and session
resumption (past the 10-minute socket cap and the 120 s idle close).
"""

from __future__ import annotations

import base64
from typing import Any, AsyncIterator, Sequence

from ..providers.gemini import format_gemini_billing_error
from ..providers.gemini_live import (
    DEFAULT_BASE_URL,
    GEMINI_LIVE_VOICES,
    GeminiLiveSession,
    LiveSessionConfig,
    ProviderError,
    resolve_voice_name,
)
from ..types import Frame, ToolSpec
from .base import LiveEvent, Usage, resample_pcm16


def usage_from(meta: dict[str, Any]) -> Usage:
    """`usageMetadata` -> Usage. Each turn bills the whole context window."""
    u = Usage()
    for d in meta.get("promptTokensDetails") or []:
        n = int(d.get("tokenCount") or 0)
        m = d.get("modality")
        if m == "AUDIO":
            u.in_audio += n
        elif m in ("IMAGE", "VIDEO"):
            u.in_image += n
        else:
            u.in_text += n
    if not meta.get("promptTokensDetails"):
        u.in_text += int(meta.get("promptTokenCount") or 0)
    for d in meta.get("responseTokensDetails") or []:
        n = int(d.get("tokenCount") or 0)
        if d.get("modality") == "AUDIO":
            u.out_audio += n
        else:
            u.out_text += n
    if not meta.get("responseTokensDetails"):
        u.out_text += int(meta.get("responseTokenCount") or 0)
    u.out_text += int(meta.get("thoughtsTokenCount") or 0)
    return u


def language_codes_for(language: str | None) -> tuple[str, ...]:
    raw = (language or "").strip().lower()
    if raw in {"", "auto", "detect", "hinglish"}:
        return ()
    if raw == "en":
        return ("en-US", "en-IN")
    if raw == "hi":
        return ("hi-IN",)
    if len(raw) == 2 and raw.isalpha():
        return (raw,)
    return ()


def normalize_media_resolution(value: str | None) -> str | None:
    raw = (value or "").strip().upper()
    if not raw:
        return "MEDIA_RESOLUTION_HIGH"
    if raw in {"LOW", "MEDIA_RESOLUTION_LOW"}:
        return "MEDIA_RESOLUTION_LOW"
    if raw in {"HIGH", "MEDIA_RESOLUTION_HIGH"}:
        return "MEDIA_RESOLUTION_HIGH"
    if raw in {"MEDIUM", "MEDIA_RESOLUTION_MEDIUM"}:
        return "MEDIA_RESOLUTION_MEDIUM"
    return raw


class GeminiLiveBackend:
    max_fps = 1.0
    audio_rate = 16_000  # native rate; the API also resamples other rates
    prefers_crops = False  # frames are a video stream: keep them whole

    def __init__(
        self,
        model: str = "gemini-4-live",
        *,
        api_key: str | None,
        base_url: str = DEFAULT_BASE_URL,
        silence_ms: int | None = 650,
        prefix_padding_ms: int | None = 220,
        proactive_video: bool = False,
        thinking_level: str | None = None,
        non_blocking_tools: bool = True,
        media_resolution: str | None = "MEDIA_RESOLUTION_HIGH",
        voice_name: str | None = "Kore",
        language: str | None = None,
    ):
        if not api_key:
            raise ProviderError("no Gemini API key (set GEMINI_API_KEY)")
        self.model = model.removeprefix("models/")
        self.name = f"gemini-live:{self.model}"
        self._key = api_key
        self.base_url = base_url
        level = (thinking_level or "").strip().upper() or None
        self.config = LiveSessionConfig(
            input_audio_transcription=True,
            input_language_codes=language_codes_for(language),
            silence_duration_ms=silence_ms,
            prefix_padding_ms=prefix_padding_ms,
            proactive_video=proactive_video,
            thinking_level=level,
            non_blocking_tools=non_blocking_tools,
            media_resolution=normalize_media_resolution(media_resolution),
            voice_name=resolve_voice_name(voice_name) if voice_name else None,
            max_reconnects=1_000_000,
            recv_timeout_s=0.0,
        )
        self.session: GeminiLiveSession | None = None
        self.frames_sent = 0
        self._audio_out_chunks = 0

    async def connect(self, system: str, tools: Sequence[ToolSpec]) -> None:
        self.session = GeminiLiveSession(
            model=self.model,
            api_key=self._key,
            base_url=self.base_url,
            config=self.config,
            system_instruction=system,
            tools=tools,
        )
        await self.session.connect()

    @property
    def reconnects(self) -> int:
        return self.session.state.reconnect_count if self.session else 0

    @property
    def idle_s(self) -> float:
        s = self.session
        if s is None or s.last_send_at is None:
            return 0.0
        return s._clock() - s.last_send_at

    async def send_audio(self, pcm: bytes, rate: int) -> None:
        chunk = resample_pcm16(pcm, rate, self.audio_rate)
        await self.session.send_audio(chunk, sample_rate=self.audio_rate)

    async def send_frame(self, frame: Frame, note: str = "", *, wait: bool = False) -> bool:
        ok = await self.session.send_frame(frame, wait=wait)
        if ok:
            self.frames_sent += 1
        return ok

    async def send_text(self, text: str) -> None:
        await self.session.send_text(text)

    async def send_tool_result(
        self, call_id: str, name: str, result: dict, *, scheduling: str | None = None
    ) -> None:
        await self.session.send_tool_response([{"id": call_id, "name": name, "response": result}], scheduling=scheduling)

    async def events(self) -> AsyncIterator[LiveEvent]:
        s = self.session
        while True:
            try:
                msg = await s.recv_message()
            except ProviderError as exc:
                yield LiveEvent("error", text=str(exc))
                yield LiveEvent("closed")
                return
            if "error" in msg:
                err = msg["error"]
                raw_err = str(err.get("message") or err.get("status") or err.get("code") or "error")
                yield LiveEvent("error", text=format_gemini_billing_error(raw_err, self.model))
                continue
            call = msg.get("toolCall")
            if isinstance(call, dict):
                for fc in call.get("functionCalls") or []:
                    yield LiveEvent(
                        "tool_call", call_id=str(fc.get("id", "")), name=fc.get("name", ""), args=fc.get("args") or {}
                    )
            cancel = msg.get("toolCallCancellation") or msg.get("tool_call_cancellation")
            if isinstance(cancel, dict):
                ids = [str(i) for i in (cancel.get("ids") or [])]
                if ids:
                    yield LiveEvent("tool_cancel", args={"ids": ids})
            va = msg.get("voiceActivity")
            if isinstance(va, dict):
                yield LiveEvent("activity", active=va.get("type") == "ACTIVITY_START")
            sc = msg.get("serverContent")
            if isinstance(sc, dict):
                tx = sc.get("inputTranscription")
                if isinstance(tx, dict) and (tx.get("text") or tx.get("finished")):
                    yield LiveEvent("transcript_in", text=tx.get("text") or "", final=bool(tx.get("finished")))
                # Text riding on the interrupted message is the tail of the
                # reply just cut off. LiveAgent clears its reply on
                # "interrupted", so yielding that tail after it would open the
                # next reply with it. Display only: audio is left as it was.
                interrupted = bool(sc.get("interrupted"))
                if interrupted:
                    yield LiveEvent("interrupted")
                turn = sc.get("modelTurn")
                if isinstance(turn, dict):
                    for part in turn.get("parts") or []:
                        if not isinstance(part, dict) or part.get("thought"):
                            continue
                        inline = part.get("inlineData")
                        if isinstance(inline, dict) and inline.get("data"):
                            pcm_out = base64.b64decode(inline["data"])
                            self._audio_out_chunks += 1
                            if self._audio_out_chunks == 1 or self._audio_out_chunks % 25 == 0:
                                import sys

                                print(
                                    f"[gemini-live] audio_out_chunks={self._audio_out_chunks} bytes={len(pcm_out)}",
                                    file=sys.stderr,
                                    flush=True,
                                )
                            yield LiveEvent("audio_out", audio=pcm_out)
                        if part.get("text") and not interrupted:
                            yield LiveEvent("transcript_out", text=part["text"])
                out = sc.get("outputTranscription")
                if isinstance(out, dict) and out.get("text") and not interrupted:
                    yield LiveEvent("transcript_out", text=out["text"])
                if sc.get("turnComplete") and sc.get("interactionStatus") != "IN_PROGRESS":
                    yield LiveEvent("turn_complete")
            meta = msg.get("usageMetadata")
            if isinstance(meta, dict):
                yield LiveEvent("usage", usage=usage_from(meta))

    def abort(self) -> None:
        if self.session is not None and hasattr(self.session, "abort"):
            self.session.abort()

    async def close(self) -> None:
        self.abort()
        if self.session is not None:
            await self.session.close()


def create(model: str, config, **kw) -> GeminiLiveBackend:
    # Keep gemini-4-live instantaneous (sub-second tool calling): do not force
    # planner thinkingConfig onto the real-time audio/screen session unless asked.
    kw.setdefault("media_resolution", getattr(config, "live_media_resolution", "MEDIA_RESOLUTION_HIGH"))
    kw.setdefault("voice_name", getattr(config, "live_voice", "Kore"))
    kw.setdefault("language", getattr(config, "stt_language", "") or getattr(config, "language", ""))
    return GeminiLiveBackend(
        model or "gemini-4-live",
        api_key=config.api_key("gemini"),
        base_url=config.base_url("gemini") or DEFAULT_BASE_URL,
        **kw,
    )
