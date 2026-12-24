"""Loopback client for the native Airfall Rust sidecar & 60fps binary UDP overlay channel."""

from __future__ import annotations

from .time_machine import record_action
import asyncio
import http.client
import json
import os
import socket
import struct
import threading
from typing import Any
from urllib.parse import urlencode, urlparse


def udp_token_tag(token: str) -> bytes:
    """64-bit FNV-1a tag matching `overlay::udp_token_tag` in Rust."""
    if not token:
        return b"\x00" * 8
    h = 0xCBF29CE484222325
    for b in token.encode("utf-8"):
        h ^= b
        h = (h * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return struct.pack("<Q", h)


def encode_udp_tracker_packet(
    *,
    token: str = "",
    kind: int,
    x: float = 0.0,
    y: float = 0.0,
    w: float = 0.0,
    h: float = 0.0,
    rgba: tuple[int, int, int, int] = (248, 250, 252, 248),
    overlay_id: str = "",
    text: str = "",
    flags: int = 0,
) -> bytes:
    """Encode a 37-byte+ binary `ATRK` packet for the Rust Direct2D UDP receiver."""
    id_bytes = (overlay_id or "").encode("utf-8")[:250]
    text_bytes = (text or "").encode("utf-8")[:1500]
    r, g, b, a = (max(0, min(255, int(c))) for c in rgba)
    header = struct.pack(
        "<4s8sBBffffBBBBBH",
        b"ATRK",
        udp_token_tag(token),
        int(kind) & 0xFF,
        int(flags) & 0xFF,
        float(x),
        float(y),
        float(w),
        float(h),
        r,
        g,
        b,
        a,
        len(id_bytes),
        len(text_bytes),
    )
    return header + id_bytes + text_bytes


class ShellClient:
    """Fast loopback client for UIA manifests, physical DXGI crops, WinRT OCR, app index & UDP overlays."""

    def __init__(
        self,
        api_url: str | None = None,
        udp_addr: str | None = None,
        token: str | None = None,
    ) -> None:
        self.api_url = (api_url if api_url is not None else os.environ.get("AIRFALL_SHELL_API", "")).strip()
        self.udp_addr = (udp_addr if udp_addr is not None else os.environ.get("AIRFALL_TRACKER_UDP", "")).strip()
        self.token = token if token is not None else os.environ.get("AIRFALL_SHELL_TOKEN", "")
        self._lock = threading.Lock()
        self._udp_sock: socket.socket | None = None

        parsed = urlparse(self.api_url) if self.api_url else None
        self._host = parsed.hostname if parsed and parsed.hostname else "127.0.0.1"
        self._port = parsed.port if parsed and parsed.port else 0

        self._udp_host: str | None = None
        self._udp_port: int = 0
        if self.udp_addr and ":" in self.udp_addr:
            h, _, p = self.udp_addr.rpartition(":")
            try:
                self._udp_host = h.strip("[]") or "127.0.0.1"
                self._udp_port = int(p)
            except ValueError:
                self._udp_host = None
                self._udp_port = 0

    @property
    def available(self) -> bool:
        return bool(self.api_url and self._port > 0)

    @property
    def udp_available(self) -> bool:
        return bool(self._udp_host and self._udp_port > 0)

    def _request_sync(self, method: str, path: str, payload: dict[str, Any] | None = None, timeout: float = 4.0) -> dict[str, Any]:
        if not self.available:
            return {"ok": False, "error": "shell_sidecar_unavailable"}
        body = json.dumps(payload).encode("utf-8") if payload is not None else b""
        headers = {"Connection": "close"}
        if self.token:
            headers["X-Airfall-Token"] = self.token
        if payload is not None:
            headers["Content-Type"] = "application/json"
            headers["Content-Length"] = str(len(body))
        conn = http.client.HTTPConnection(self._host, self._port, timeout=timeout)
        try:
            conn.request(method, path, body=body if payload is not None else None, headers=headers)
            resp = conn.getresponse()
            raw = resp.read()
            return json.loads(raw.decode("utf-8", errors="replace"))
        except Exception as exc:
            return {"ok": False, "error": f"sidecar_error: {type(exc).__name__}: {exc}"}
        finally:
            try:
                conn.close()
            except Exception:
                pass

    async def native(self, route: str, **args) -> dict[str, Any]:
        return await asyncio.to_thread(self._request_sync, "POST", "/v1/" + route, args, 7.0)

    async def uia_manifest(self) -> dict[str, Any]:
        return await asyncio.to_thread(self._request_sync, "GET", "/v1/uia/manifest", None, 2.0)

    @record_action
    async def uia_click(
        self,
        element_id: int,
        *,
        manifest_id: int | None = None,
        button: str = "left",
        count: int = 1,
        invoke_first: bool = False,
        hover_ms: int = 0,
        modifiers: list[str] | None = None,
    ) -> dict[str, Any]:
        return await asyncio.to_thread(
            self._request_sync,
            "POST",
            "/v1/uia/click",
            {
                "manifest_id": manifest_id,
                "id": int(element_id),
                "button": button,
                "count": int(count),
                "invoke_first": bool(invoke_first),
                "hover_ms": max(0, int(hover_ms)),
                "modifiers": list(modifiers or ()),
            },
            4.5,
        )

    @record_action
    async def input_click(
        self,
        x: float,
        y: float,
        *,
        button: str = "left",
        count: int = 1,
        hover_ms: int = 0,
        modifiers: list[str] | None = None,
    ) -> dict[str, Any]:
        return await asyncio.to_thread(
            self._request_sync,
            "POST",
            "/v1/input/click",
            {
                "x": float(x),
                "y": float(y),
                "button": button,
                "count": int(count),
                "hover_ms": max(0, int(hover_ms)),
                "modifiers": list(modifiers or ()),
            },
            4.5,
        )

    @record_action
    async def multi_select_points(
        self,
        points: list[tuple[float, float]],
        *,
        button: str = "left",
        modifier: str = "ctrl",
        first_unmodified: bool = True,
    ) -> dict[str, Any]:
        return await asyncio.to_thread(
            self._request_sync,
            "POST",
            "/v1/input/multi_select",
            {
                "points": [[float(px), float(py)] for px, py in points],
                "button": button,
                "modifier": modifier,
                "first_unmodified": bool(first_unmodified),
            },
            8.0,
        )

    @record_action
    async def uia_type(
        self,
        element_id: int,
        text: str,
        *,
        manifest_id: int | None = None,
        clear_first: bool = False,
        press_enter: bool = False,
    ) -> dict[str, Any]:
        return await asyncio.to_thread(
            self._request_sync,
            "POST",
            "/v1/uia/type",
            {
                "manifest_id": manifest_id,
                "id": int(element_id),
                "text": text,
                "clear_first": bool(clear_first),
                "press_enter": bool(press_enter),
            },
            21.0,
        )

    async def uia_scroll(
        self,
        *,
        manifest_id: int | None = None,
        pane_id: int | None = None,
        percent: float | None = None,
        direction: str | None = None,
        large: bool = True,
    ) -> dict[str, Any]:
        return await asyncio.to_thread(
            self._request_sync,
            "POST",
            "/v1/uia/scroll",
            {
                "manifest_id": manifest_id,
                "pane_id": pane_id,
                "percent": percent,
                "direction": direction,
                "large": bool(large),
            },
            3.0,
        )

    async def uia_select_item(
        self,
        element_id: int,
        *,
        manifest_id: int | None = None,
    ) -> dict[str, Any]:
        return await asyncio.to_thread(
            self._request_sync,
            "POST",
            "/v1/uia/select_item",
            {"manifest_id": manifest_id, "id": int(element_id)},
            3.0,
        )

    async def uia_element_at(self, x: int, y: int) -> dict[str, Any]:
        return await asyncio.to_thread(
            self._request_sync,
            "GET",
            f"/v1/uia/element_at?x={int(x)}&y={int(y)}",
            None,
            2.5,
        )

    async def demo_start(self) -> dict[str, Any]:
        return await asyncio.to_thread(self._request_sync, "POST", "/v1/demo/start", {}, 2.5)

    async def demo_stop(self) -> dict[str, Any]:
        return await asyncio.to_thread(self._request_sync, "POST", "/v1/demo/stop", {}, 3.0)

    async def demo_status(self) -> dict[str, Any]:
        return await asyncio.to_thread(self._request_sync, "GET", "/v1/demo/status", None, 2.0)

    async def capture_crop(
        self,
        x: float,
        y: float,
        *,
        coord_space: str = "norm1000",
        size: int = 420,
        frame_w: int | None = None,
        frame_h: int | None = None,
    ) -> dict[str, Any]:
        return await asyncio.to_thread(
            self._request_sync,
            "POST",
            "/v1/capture/crop",
            {
                "x": float(x),
                "y": float(y),
                "coord_space": coord_space,
                "size": int(size),
                "frame_w": frame_w,
                "frame_h": frame_h,
            },
            3.0,
        )

    async def capture_ocr(
        self,
        rect: list[float] | None = None,
        *,
        coord_space: str = "norm1000",
        frame_w: int | None = None,
        frame_h: int | None = None,
    ) -> dict[str, Any]:
        payload: dict[str, Any] = {"rect": rect, "coord_space": coord_space, "frame_w": frame_w, "frame_h": frame_h}
        return await asyncio.to_thread(self._request_sync, "POST", "/v1/capture/ocr", payload, 3.0)

    def capture_raw_sync(self, *, max_w: int = 480, window: str | None = "auto") -> dict[str, Any]:
        params = {"w": str(int(max_w))}
        if window:
            params["window"] = window
        return self._request_sync("GET", f"/v1/capture/raw?{urlencode(params)}", None, 1.5)

    @record_action
    async def open_app(self, target: str) -> dict[str, Any]:
        return await asyncio.to_thread(self._request_sync, "POST", "/v1/open_app", {"target": target}, 9.5)

    async def apps_index(self) -> dict[str, Any]:
        return await asyncio.to_thread(self._request_sync, "GET", "/v1/apps/index", None, 4.0)

    async def transcribe_wav(self, wav_bytes: bytes) -> dict[str, Any]:
        import base64

        b64 = base64.b64encode(wav_bytes).decode("ascii")
        return await asyncio.to_thread(
            self._request_sync, "POST", "/v1/audio/transcribe", {"wav_b64": b64}, 10.0
        )

    def abort_speech_stt(self) -> None:
        try:
            self._request_sync("POST", "/v1/audio/abort", {}, 0.4)
        except Exception:
            pass

    async def system_volume(
        self,
        *,
        action: str = "set",
        level: float | None = None,
        delta: float | None = None,
        mute: bool | None = None,
    ) -> dict[str, Any]:
        payload: dict[str, Any] = {"action": action}
        if level is not None:
            payload["level"] = float(level)
        if delta is not None:
            payload["delta"] = float(delta)
        if mute is not None:
            payload["mute"] = bool(mute)
        return await asyncio.to_thread(self._request_sync, "POST", "/v1/system/volume", payload, 3.0)

    async def duck_audio(self, active: bool, ratio: float = 0.12) -> dict[str, Any]:
        return await asyncio.to_thread(
            self._request_sync, "POST", "/v1/system/duck", {"active": bool(active), "ratio": float(ratio)}, 2.5
        )

    async def window_control(self, action: str, title: str = "", hwnd: int | None = None) -> dict[str, Any]:
        payload: dict[str, Any] = {"action": action, "title": title}
        if hwnd is not None:
            payload["hwnd"] = int(hwnd)
        return await asyncio.to_thread(self._request_sync, "POST", "/v1/window/control", payload, 4.0)

    @record_action
    async def handle_file_dialog(
        self,
        file_path: str,
        *,
        timeout_ms: int = 2500,
        require_exists: bool = True,
    ) -> dict[str, Any]:
        return await asyncio.to_thread(
            self._request_sync,
            "POST",
            "/v1/dialog/file",
            {
                "file_path": str(file_path),
                "timeout_ms": int(timeout_ms),
                "require_exists": bool(require_exists),
            },
            max(4.0, timeout_ms / 1000.0 + 3.0),
        )

    @record_action
    async def draw_paths(
        self,
        strokes: list[list[tuple[float, float] | list[float]]],
        *,
        step_ms: int = 6,
        canvas_rect: tuple[float, float, float, float] | list[float] | None = None,
    ) -> dict[str, Any]:
        payload: dict[str, Any] = {
            "strokes": [[[float(p[0]), float(p[1])] for p in s] for s in strokes if s],
            "step_ms": max(1, min(int(step_ms), 30)),
        }
        if canvas_rect is not None and len(canvas_rect) == 4:
            payload["canvas_rect"] = [float(v) for v in canvas_rect]
        return await asyncio.to_thread(self._request_sync, "POST", "/v1/input/draw_paths", payload, 30.0)

    async def shutdown_app(self) -> dict[str, Any]:
        return await asyncio.to_thread(self._request_sync, "POST", "/v1/app/shutdown", {}, 1.5)

    def send_udp_overlay(
        self,
        *,
        kind: int,
        overlay_id: str = "",
        x: float = 0.0,
        y: float = 0.0,
        w: float = 0.0,
        h: float = 0.0,
        rgba: tuple[int, int, int, int] = (248, 250, 252, 248),
        text: str = "",
        flags: int = 0,
    ) -> bool:
        if not self.udp_available:
            return False
        pkt = encode_udp_tracker_packet(
            token=self.token,
            kind=kind,
            x=x,
            y=y,
            w=w,
            h=h,
            rgba=rgba,
            overlay_id=overlay_id,
            text=text,
            flags=flags,
        )
        with self._lock:
            if self._udp_sock is None:
                self._udp_sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            try:
                self._udp_sock.sendto(pkt, (self._udp_host, self._udp_port))
                return True
            except Exception:
                return False
