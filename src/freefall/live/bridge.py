"""Turn-based Local Voice Bridge backend for non-realtime providers
(Anthropic Claude, OpenRouter, Local Ollama / OpenAI-compatible).

Pipeline:
    mic PCM (WASAPI) -> resample 16kHz -> EnergyVAD -> local Windows Speech STT
    (/v1/audio/transcribe) -> active LLM Provider (vision + tool calls) ->
    LiveEvent("tool_call" / "transcript_out" / "turn_complete") -> Windows SAPI TTS.
"""

from __future__ import annotations

import asyncio
import json
import time
from typing import Any, AsyncIterator, Callable, Coroutine, Sequence

from ..audio.stt import pcm_to_wav
from ..audio.vad import EnergyVAD
from ..config import split_spec
from ..providers import get_provider
from ..providers.base import Frame, Message, ProviderError
from ..types import ToolSpec
from .base import LiveEvent, Usage, resample_pcm16


def _parse_tool_line(line: str) -> tuple[str, str, dict[str, Any]] | None:
    s = line.strip()
    if not (s.startswith("{") and s.endswith("}")):
        return None
    try:
        obj = json.loads(s)
    except ValueError:
        return None
    if not isinstance(obj, dict):
        return None
    name = obj.get("tool") or obj.get("name")
    if not isinstance(name, str) or not name.strip():
        return None
    args = obj.get("args") if "args" in obj else obj.get("arguments")
    if isinstance(args, str):
        try:
            args = json.loads(args or "{}")
        except ValueError:
            args = {}
    if not isinstance(args, dict):
        args = {}
    call_id = str(obj.get("id") or obj.get("call_id") or "")
    return name.strip(), call_id, args


class VoiceBridgeBackend:
    """Universal `LiveBackend` adapter powered by local VAD + Win32 Speech STT + any `Provider`."""

    max_fps = 1.0
    audio_rate = 16_000
    prefers_crops = False

    def __init__(
        self,
        provider_spec: str,
        *,
        config,
        shell: Any = None,
        silence_ms: int = 900,
        transcribe_fn: Callable[[bytes], Coroutine[Any, Any, str]] | None = None,
    ) -> None:
        self.config = config
        self.provider_spec = (provider_spec or "").strip() or getattr(config, "provider", "openrouter:openrouter/free")
        vendor, model = split_spec(self.provider_spec)
        self.vendor = vendor
        self.model = model
        self.name = f"bridge:{self.provider_spec}"
        self.shell = shell
        self.silence_ms = max(350, int(silence_ms))
        self._transcribe_fn = transcribe_fn
        self._provider = get_provider(self.provider_spec, config)

        self._vad: EnergyVAD | None = None
        self._system = ""
        self._tools: Sequence[ToolSpec] = ()
        self._history: list[Message] = []
        self.local_command = None
        self._last_frame: Frame | None = None
        self.frames_sent = 0
        self.reconnects = 0

        self._queue: asyncio.Queue[LiveEvent | None] = asyncio.Queue()
        self._aborted = False
        self._closed = False
        self._turn_seq = 0
        self._call_seq = 0
        self._turn_task: asyncio.Task | None = None
        self._stt_tasks: set[asyncio.Task] = set()
        self._pending_calls: dict[str, asyncio.Future[dict[str, Any]]] = {}

    async def connect(self, system: str, tools: Sequence[ToolSpec]) -> None:
        # Validate provider key upfront so Mic fails fast with a helpful message.
        self._provider = get_provider(self.provider_spec, self.config)
        if self.vendor in {"anthropic", "openai", "gemini", "openrouter"}:
            if not self.config.api_key(self.vendor):
                raise ProviderError(f"no {self.vendor} API key configured")
        self._system = system
        self._tools = list(tools)
        self._vad = EnergyVAD(rate=self.audio_rate, hangover_ms=self.silence_ms)
        self._aborted = False
        self._closed = False

    async def _transcribe_wav(self, wav: bytes) -> str:
        if self._aborted:
            return ""
        if self._transcribe_fn is not None:
            return (await self._transcribe_fn(wav)).strip()
        if self.shell is not None and hasattr(self.shell, "transcribe_wav"):
            res = await self.shell.transcribe_wav(wav)
            if isinstance(res, dict) and res.get("ok"):
                return str(res.get("text") or "").strip()
            err = str(res.get("error") or "") if isinstance(res, dict) else ""
            if err and "abort" not in err.lower():
                await self._queue.put(LiveEvent("error", text=f"Local STT: {err}"))
                return ""
        return ""

    async def send_audio(self, pcm: bytes, rate: int) -> None:
        if self._aborted or self._closed or not pcm or self._vad is None:
            return
        pcm16 = resample_pcm16(pcm, rate, self.audio_rate)
        for ev in self._vad.feed(pcm16, emit_speech=False):
            if ev.kind == "start":
                await self._queue.put(LiveEvent("activity", active=True))
                if self._turn_task is not None and not self._turn_task.done():
                    self._turn_task.cancel()
                    await self._queue.put(LiveEvent("interrupted"))
            elif ev.kind == "end":
                await self._queue.put(LiveEvent("activity", active=False))
                if ev.pcm:
                    t = asyncio.create_task(self._handle_speech_segment(ev.pcm))
                    self._stt_tasks.add(t)
                    t.add_done_callback(self._stt_tasks.discard)

    async def _handle_speech_segment(self, pcm16: bytes) -> None:
        if self._aborted or self._closed:
            return
        try:
            wav = pcm_to_wav(pcm16, self.audio_rate)
            async with asyncio.timeout(12.0):
                text = await self._transcribe_wav(wav)
        except asyncio.CancelledError:
            return
        except TimeoutError:
            await self._queue.put(LiveEvent("error", text="Local speech recognition timed out"))
            return
        except Exception as exc:
            await self._queue.put(LiveEvent("error", text=f"Local speech error: {exc}"))
            return
        if not text or self._aborted or self._closed:
            return
        await self._queue.put(LiveEvent("transcript_in", text=text, final=True))
        if self.local_command and await self.local_command(text):
            return
        await self._start_turn(text)

    async def send_frame(self, frame: Frame, note: str = "") -> bool:
        if self._aborted or self._closed:
            return False
        self._last_frame = frame
        self.frames_sent += 1
        return True

    async def send_text(self, text: str) -> None:
        clean = (text or "").strip()
        if not clean or self._aborted or self._closed:
            return
        await self._start_turn(clean)

    async def send_tool_result(
        self, call_id: str, name: str, result: dict, *, scheduling: str | None = None
    ) -> None:
        fut = self._pending_calls.pop(call_id, None)
        if fut is not None and not fut.done():
            fut.set_result(result)

    async def _start_turn(self, text: str) -> None:
        if self._turn_task is not None and not self._turn_task.done():
            self._turn_task.cancel()
        self._turn_seq += 1
        self._turn_task = asyncio.create_task(self._run_turn(text))

    async def _run_turn(self, user_text: str) -> None:
        if self._aborted or self._closed:
            return
        self._history.append(Message("user", user_text))
        if len(self._history) > 12:
            self._history = self._history[-12:]
        loop = asyncio.get_running_loop()

        try:
            for depth in range(4):
                if self._aborted or self._closed:
                    return
                msgs = [Message("system", self._system)] + list(self._history)
                imgs = (self._last_frame,) if self._last_frame is not None else ()
                pending_text: list[str] = []
                tool_calls: list[tuple[str, str, dict[str, Any]]] = []
                buf = ""

                async with asyncio.timeout(35.0):
                    async for tok in self._provider.stream(msgs, images=imgs, tools=self._tools, max_tokens=700):
                        if self._aborted or self._closed:
                            return
                        buf += tok
                        while "\n" in buf:
                            line, buf = buf.split("\n", 1)
                            parsed = _parse_tool_line(line)
                            if parsed is not None:
                                name, cid, args = parsed
                                if not cid:
                                    self._call_seq += 1
                                    cid = f"bridge_{self._call_seq}"
                                tool_calls.append((name, cid, args))
                            elif line:
                                out_chunk = line + "\n"
                                pending_text.append(out_chunk)
                                await self._queue.put(LiveEvent("transcript_out", text=out_chunk))
                    if buf.strip():
                        parsed = _parse_tool_line(buf)
                        if parsed is not None:
                            name, cid, args = parsed
                            if not cid:
                                self._call_seq += 1
                                cid = f"bridge_{self._call_seq}"
                            tool_calls.append((name, cid, args))
                        else:
                            pending_text.append(buf)
                            await self._queue.put(LiveEvent("transcript_out", text=buf))

                reply_text = "".join(pending_text).strip()
                if reply_text:
                    self._history.append(Message("assistant", reply_text))

                if not tool_calls:
                    await self._queue.put(LiveEvent("turn_complete"))
                    return

                # Dispatch emitted tool calls to LiveAgent and await results cleanly.
                futs: list[tuple[str, str, asyncio.Future[dict[str, Any]]]] = []
                for name, cid, args in tool_calls:
                    fut: asyncio.Future[dict[str, Any]] = loop.create_future()
                    self._pending_calls[cid] = fut
                    futs.append((name, cid, fut))
                    await self._queue.put(LiveEvent("tool_call", call_id=cid, name=name, args=args))

                results_summary: list[str] = []
                async with asyncio.timeout(25.0):
                    for name, cid, fut in futs:
                        res = await fut
                        results_summary.append(f"{name}: {json.dumps(res, ensure_ascii=False)[:350]}")

                # Avoid nagging another turn when execute_goal was dispatched asynchronously.
                if any(name == "execute_goal" for name, _, _ in futs):
                    await self._queue.put(LiveEvent("turn_complete"))
                    return

                self._history.append(
                    Message(
                        "user",
                        "[Tool Results]\n"
                        + "\n".join(results_summary)
                        + "\nReply in 2-8 concise spoken words confirming the result, or invoke the next tool.",
                    )
                )
        except asyncio.CancelledError:
            return
        except TimeoutError:
            await self._queue.put(LiveEvent("error", text=f"{self.vendor} timed out waiting for reply"))
            await self._queue.put(LiveEvent("turn_complete"))
        except Exception as exc:
            await self._queue.put(LiveEvent("error", text=str(exc)[:220]))
            await self._queue.put(LiveEvent("turn_complete"))

    async def events(self) -> AsyncIterator[LiveEvent]:
        while True:
            ev = await self._queue.get()
            if ev is None:
                yield LiveEvent("closed")
                return
            yield ev

    def abort(self) -> None:
        self._aborted = True
        if self._turn_task is not None and not self._turn_task.done():
            self._turn_task.cancel()
        for t in list(self._stt_tasks):
            if not t.done():
                t.cancel()
        for fut in list(self._pending_calls.values()):
            if not fut.done():
                fut.cancel()
        self._pending_calls.clear()
        if self.shell is not None and hasattr(self.shell, "abort_speech_stt"):
            try:
                self.shell.abort_speech_stt()
            except Exception:
                pass
        if not self._closed:
            self._closed = True
            self._queue.put_nowait(None)

    async def close(self) -> None:
        self.abort()
        tasks = [t for t in [self._turn_task, *self._stt_tasks] if t is not None and not t.done()]
        if tasks:
            await asyncio.gather(*tasks, return_exceptions=True)


def create(model: str, config, **kw) -> VoiceBridgeBackend:
    spec = (model or "").strip()
    if ":" not in spec:
        vendor = (getattr(config, "provider", "") or "openrouter:openrouter/free").split(":", 1)[0]
        spec = f"{vendor}:{spec}" if spec else getattr(config, "provider", "openrouter:openrouter/free")
    return VoiceBridgeBackend(spec, config=config, shell=kw.pop("shell", None), **kw)
