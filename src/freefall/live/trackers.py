"""Real-time 30-60fps local vision trackers (MediaPipe FaceDetector & HandLandmarker + One-Euro filter)."""

from __future__ import annotations

import asyncio
import base64
import math
import os
import sys
import time
from collections import deque
from dataclasses import dataclass
from io import BytesIO
from pathlib import Path
from typing import Any

from PIL import Image, ImageChops

from .shell_client import ShellClient

np = None
mp = None
BaseOptions = None
FaceDetector = None
FaceDetectorOptions = None
HandLandmarker = None
HandLandmarkerOptions = None
_HAS_MEDIAPIPE: bool | None = None


def _load_mediapipe() -> bool:
    """Lazily import numpy + MediaPipe only when a visual tracker is bound so Live startup never stalls."""
    global np, mp, BaseOptions, FaceDetector, FaceDetectorOptions, HandLandmarker, HandLandmarkerOptions, _HAS_MEDIAPIPE
    if _HAS_MEDIAPIPE is not None:
        return _HAS_MEDIAPIPE
    try:
        import numpy as _np
        import mediapipe as _mp
        from mediapipe.tasks.python import BaseOptions as _BaseOptions
        from mediapipe.tasks.python.vision import (
            FaceDetector as _FaceDetector,
            FaceDetectorOptions as _FaceDetectorOptions,
            HandLandmarker as _HandLandmarker,
            HandLandmarkerOptions as _HandLandmarkerOptions,
        )

        np = _np
        mp = _mp
        BaseOptions = _BaseOptions
        FaceDetector = _FaceDetector
        FaceDetectorOptions = _FaceDetectorOptions
        HandLandmarker = _HandLandmarker
        HandLandmarkerOptions = _HandLandmarkerOptions
        _HAS_MEDIAPIPE = True
    except Exception:
        np = None
        mp = None
        BaseOptions = None
        FaceDetector = None
        FaceDetectorOptions = None
        HandLandmarker = None
        HandLandmarkerOptions = None
        _HAS_MEDIAPIPE = False
    return _HAS_MEDIAPIPE


COLOR_RGBA = {
    "white": (248, 250, 252, 248),
    "red": (239, 68, 68, 248),
    "green": (34, 197, 94, 248),
    "emerald": (34, 197, 94, 248),
    "yellow": (250, 204, 21, 248),
    "amber": (245, 158, 11, 248),
    "blue": (59, 130, 246, 248),
    "cyan": (34, 211, 238, 248),
}


def find_model_asset(filename: str) -> Path | None:
    """Locate bundled `.tflite` / `.task` MediaPipe assets across dev, deployed, and AppData paths."""
    candidates: list[Path] = []
    here = Path(__file__).resolve()
    for p in here.parents:
        candidates.append(p / "assets" / "airfall" / "models" / filename)
    exe_dir = Path(sys.executable).resolve().parent
    candidates.extend(
        [
            exe_dir / "assets" / "airfall" / "models" / filename,
            exe_dir.parent / "assets" / "airfall" / "models" / filename,
            exe_dir.parent.parent / "assets" / "airfall" / "models" / filename,
            Path(os.environ.get("APPDATA", "")) / "Airfall" / "models" / filename,
            Path(os.environ.get("LOCALAPPDATA", "")) / "Airfall" / "models" / filename,
        ]
    )
    for c in candidates:
        if c and c.is_file():
            return c
    return None


class OneEuroFilter:
    """Jitter-free, zero-lag 1-Euro low-pass filter for 60fps overlay coordinates."""

    def __init__(self, min_cutoff: float = 1.2, beta: float = 0.04, d_cutoff: float = 1.0) -> None:
        self.min_cutoff = float(min_cutoff)
        self.beta = float(beta)
        self.d_cutoff = float(d_cutoff)
        self._x_prev: float | None = None
        self._dx_prev: float = 0.0
        self._t_prev: float | None = None

    @staticmethod
    def _alpha(cutoff: float, dt: float) -> float:
        tau = 1.0 / (2.0 * math.pi * max(1e-4, cutoff))
        return 1.0 / (1.0 + tau / max(1e-4, dt))

    def filter(self, x: float, t: float | None = None) -> float:
        now = time.monotonic() if t is None else float(t)
        if self._x_prev is None or self._t_prev is None:
            self._x_prev = float(x)
            self._dx_prev = 0.0
            self._t_prev = now
            return float(x)
        dt = max(1e-3, now - self._t_prev)
        dx = (float(x) - self._x_prev) / dt
        a_d = self._alpha(self.d_cutoff, dt)
        dx_hat = a_d * dx + (1.0 - a_d) * self._dx_prev
        cutoff = self.min_cutoff + self.beta * abs(dx_hat)
        a = self._alpha(cutoff, dt)
        x_hat = a * float(x) + (1.0 - a) * self._x_prev
        self._x_prev = x_hat
        self._dx_prev = dx_hat
        self._t_prev = now
        return x_hat


class OneEuroBoxFilter:
    def __init__(self, min_cutoff: float = 1.2, beta: float = 0.04) -> None:
        self.fx = OneEuroFilter(min_cutoff=min_cutoff, beta=beta)
        self.fy = OneEuroFilter(min_cutoff=min_cutoff, beta=beta)
        self.fw = OneEuroFilter(min_cutoff=min_cutoff, beta=beta)
        self.fh = OneEuroFilter(min_cutoff=min_cutoff, beta=beta)

    def update(self, x: float, y: float, w: float, h: float, t: float | None = None) -> tuple[float, float, float, float]:
        now = time.monotonic() if t is None else float(t)
        return (
            self.fx.filter(x, now),
            self.fy.filter(y, now),
            self.fw.filter(w, now),
            self.fh.filter(h, now),
        )


def _dist2(a: Any, b: Any) -> float:
    return (float(a.x) - float(b.x)) ** 2 + (float(a.y) - float(b.y)) ** 2


def count_fingers_from_landmarks(landmarks: list[Any], handedness: str = "Right", *, mirrored: bool = True) -> int:
    """Count extended fingers (0..5) on one 21-point hand landmark set.

    Handles both palm-to-camera handedness and horizontal thumb extension robustly via
    distance-from-pinky-MCP + orientation-invariant checks so mirrored Windows Camera preview works accurately.
    """
    if not landmarks or len(landmarks) < 21:
        return 0
    wrist = landmarks[0]
    count = 0

    # Index(8/6), Middle(12/10), Ring(16/14), Pinky(20/18): tip higher than PIP OR farther from wrist than PIP*1.12.
    for tip_i, pip_i in ((8, 6), (12, 10), (16, 14), (20, 18)):
        tip = landmarks[tip_i]
        pip = landmarks[pip_i]
        if float(tip.y) < float(pip.y) - 0.015 or _dist2(tip, wrist) > _dist2(pip, wrist) * 1.18:
            count += 1

    # Thumb: compare tip(4) vs IP(3) horizontal/radial distance relative to pinky_mcp(17) & index_mcp(5).
    thumb_tip = landmarks[4]
    thumb_ip = landmarks[3]
    thumb_mcp = landmarks[2]
    index_mcp = landmarks[5]
    pinky_mcp = landmarks[17]
    # Geometric outward check works identically regardless of Left/Right or mirrored preview!
    far_from_pinky = _dist2(thumb_tip, pinky_mcp) > _dist2(thumb_ip, pinky_mcp) * 1.15
    far_from_index = _dist2(thumb_tip, index_mcp) > _dist2(thumb_mcp, index_mcp) * 0.92
    if far_from_pinky and far_from_index:
        count += 1
    else:
        is_right = (handedness or "Right").strip().lower().startswith("r")
        sign = 1 if (is_right ^ mirrored) else -1
        if (float(thumb_tip.x) - float(thumb_ip.x)) * sign > 0.028 and far_from_pinky:
            count += 1
    return min(5, count)


class FingerStabilityDebouncer:
    """3-frame consensus debounce so rapid motion never flickers transient wrong counts."""

    def __init__(self, window: int = 3) -> None:
        self.window = max(1, int(window))
        self.history: deque[int] = deque(maxlen=self.window)
        self.stable: int | None = None

    def push(self, count: int) -> int:
        val = max(0, min(10, int(count)))
        self.history.append(val)
        if len(self.history) >= self.window and len(set(self.history)) == 1:
            self.stable = val
        elif self.stable is None:
            self.stable = val
        return self.stable


@dataclass
class BoundTracker:
    overlay_id: str
    tracker_type: str
    task: asyncio.Task
    options: dict[str, Any]


class TrackerManager:
    """Owns active 30-60fps local MediaPipe trackers and pixel-diff semantic watches."""

    def __init__(self, session, shell: ShellClient, agent_vision_fn=None) -> None:
        self.s = session
        self.shell = shell
        self.vision_fn = agent_vision_fn
        self.active: dict[str, BoundTracker] = {}
        self._face_detector: Any = None
        self._hand_landmarker: Any = None

    def _ensure_face_detector(self) -> Any:
        if self._face_detector is not None:
            return self._face_detector
        if not _load_mediapipe():
            raise RuntimeError("mediapipe package not installed")
        model = find_model_asset("blaze_face_short_range.tflite")
        if model is None:
            raise RuntimeError("blaze_face_short_range.tflite missing in assets/airfall/models")
        opts = FaceDetectorOptions(
            base_options=BaseOptions(model_asset_path=str(model)),
            min_detection_confidence=0.45,
        )
        self._face_detector = FaceDetector.create_from_options(opts)
        return self._face_detector

    def _ensure_hand_landmarker(self) -> Any:
        if self._hand_landmarker is not None:
            return self._hand_landmarker
        if not _load_mediapipe():
            raise RuntimeError("mediapipe package not installed")
        model = find_model_asset("hand_landmarker.task")
        if model is None:
            raise RuntimeError("hand_landmarker.task missing in assets/airfall/models")
        opts = HandLandmarkerOptions(
            base_options=BaseOptions(model_asset_path=str(model)),
            num_hands=2,
            min_hand_detection_confidence=0.45,
            min_hand_presence_confidence=0.45,
            min_tracking_confidence=0.45,
        )
        self._hand_landmarker = HandLandmarker.create_from_options(opts)
        return self._hand_landmarker

    def _grab_rgb_sync(self, window_hint: str | None) -> tuple[np.ndarray, int, int, int, int] | None:
        if self.shell.available:
            res = self.shell.capture_raw_sync(max_w=480, window=window_hint or "auto")
            if res.get("ok") and isinstance(res.get("frame"), dict):
                f = res["frame"]
                raw = base64.b64decode(f["rgb_base64"])
                w, h = int(f["width"]), int(f["height"])
                arr = np.frombuffer(raw, dtype=np.uint8).reshape((h, w, 3))
                return arr, int(f["src_origin_x"]), int(f["src_origin_y"]), int(f["src_w"]), int(f["src_h"])
        frame = self.s.ring.newest()
        if frame is None:
            return None
        with Image.open(BytesIO(frame.jpeg)) as im:
            rgb = im.convert("RGB")
            arr = np.asarray(rgb, dtype=np.uint8)
            return arr, 0, 0, frame.width, frame.height

    async def _push_overlay(
        self,
        *,
        kind: int,
        overlay_id: str,
        x: float,
        y: float,
        w: float,
        h: float,
        rgba: tuple[int, int, int, int],
        text: str = "",
    ) -> None:
        if self.shell.udp_available:
            self.shell.send_udp_overlay(
                kind=kind,
                overlay_id=overlay_id,
                x=x,
                y=y,
                w=w,
                h=h,
                rgba=rgba,
                text=text,
            )
            return
        shape_name = "rect" if kind == 1 else "circle" if kind in {3, 4} else "rect"
        hex_col = f"#{rgba[0]:02X}{rgba[1]:02X}{rgba[2]:02X}"
        if kind == 2:
            await self.s.emit(
                "ink.draw",
                shape="rect",
                params={"kind": "callout", "id": overlay_id, "x": int(x), "y": int(y), "text": text, "unit": "physical"},
                color=hex_col,
                ttl_ms=2500,
            )
        else:
            await self.s.emit(
                "ink.draw",
                shape=shape_name,
                params={"kind": "box" if kind == 1 else "circle", "id": overlay_id, "x": int(x), "y": int(y), "w": int(w), "h": int(h), "label": None, "unit": "physical"},
                color=hex_col,
                ttl_ms=2500,
            )

    async def bind(self, overlay_id: str, tracker_type: str, options: dict[str, Any] | None = None) -> dict[str, Any]:
        oid = (overlay_id or tracker_type or "tracker").strip()
        ttype = (tracker_type or "face_head").strip().lower()
        opts = dict(options or {})
        await self.unbind(oid, clear_overlay=False)

        if ttype in {"face_head", "head", "face"}:
            async with asyncio.timeout(12.0):
                await asyncio.to_thread(self._ensure_face_detector)
            task = asyncio.create_task(self._run_face_head(oid, opts))
        elif ttype in {"finger_count", "fingers", "hand"}:
            async with asyncio.timeout(12.0):
                await asyncio.to_thread(self._ensure_hand_landmarker)
            task = asyncio.create_task(self._run_finger_count(oid, opts))
        elif ttype in {"semantic_watch", "watch"}:
            task = asyncio.create_task(self._run_semantic_watch(oid, opts))
        else:
            return {"ok": False, "error": f"unknown tracker_type {tracker_type!r}"}

        self.active[oid] = BoundTracker(overlay_id=oid, tracker_type=ttype, task=task, options=opts)
        return {"ok": True, "overlay_id": oid, "tracker_type": ttype, "fps_target": 60 if ttype != "semantic_watch" else 2}

    async def unbind(self, overlay_id: str = "", *, clear_overlay: bool = True) -> dict[str, Any]:
        targets = [overlay_id] if overlay_id else list(self.active.keys())
        stopped: list[str] = []
        for oid in targets:
            bt = self.active.pop(oid, None)
            if bt is not None and not bt.task.done():
                bt.task.cancel()
                try:
                    await bt.task
                except BaseException:
                    pass
                stopped.append(oid)
            if clear_overlay:
                if self.shell.udp_available:
                    self.shell.send_udp_overlay(kind=0, overlay_id=oid)
                try:
                    await self.s.emit("ink.draw", shape="clear", params={"id": oid}, ttl_ms=0)
                except Exception:
                    pass
        return {"ok": True, "stopped": stopped}

    async def stop_all(self) -> None:
        await self.unbind("", clear_overlay=False)

    async def _run_face_head(self, oid: str, opts: dict[str, Any]) -> None:
        col_name = str(opts.get("color") or "white").strip().lower()
        rgba = COLOR_RGBA.get(col_name, COLOR_RGBA["white"])
        kind = 4 if str(opts.get("style") or "").lower() == "reticle" else 1  # precision brackets default
        window_hint = str(opts.get("window") or "auto")
        filt = OneEuroBoxFilter(min_cutoff=1.2, beta=0.045)
        detector = self._ensure_face_detector()

        while True:
            try:
                grabbed = await asyncio.to_thread(self._grab_rgb_sync, window_hint)
                if grabbed is not None:
                    arr, ox, oy, sw, sh = grabbed
                    h_img, w_img = arr.shape[:2]
                    mp_img = mp.Image(image_format=mp.ImageFormat.SRGB, data=arr)
                    res = await asyncio.to_thread(detector.detect, mp_img)
                    if res and res.detections:
                        # Largest detected face
                        det = max(res.detections, key=lambda d: d.bounding_box.width * d.bounding_box.height)
                        bb = det.bounding_box
                        gx = ox + (bb.origin_x / max(1, w_img)) * sw
                        gy = oy + (bb.origin_y / max(1, h_img)) * sh
                        gw = (bb.width / max(1, w_img)) * sw
                        gh = (bb.height / max(1, h_img)) * sh
                        sx, sy, sw_f, sh_f = filt.update(gx, gy, gw, gh)
                        lbl = str(opts.get("label") or "").strip()
                        if lbl.lower() in {"solid fill head", "face_head", "live_tracker"}:
                            lbl = ""
                        await self._push_overlay(kind=kind, overlay_id=oid, x=sx, y=sy, w=sw_f, h=sh_f, rgba=rgba, text=lbl)
            except asyncio.CancelledError:
                raise
            except Exception:
                pass
            await asyncio.sleep(0.018)  # ~55-60fps target cadence

    async def _run_finger_count(self, oid: str, opts: dict[str, Any]) -> None:
        col_name = str(opts.get("color") or "white").strip().lower()
        rgba = COLOR_RGBA.get(col_name, COLOR_RGBA["white"])
        window_hint = str(opts.get("window") or "auto")
        landmarker = self._ensure_hand_landmarker()
        debouncer = FingerStabilityDebouncer(window=3)
        last_sent_text: str | None = None
        last_heartbeat = 0.0

        while True:
            try:
                grabbed = await asyncio.to_thread(self._grab_rgb_sync, window_hint)
                if grabbed is not None:
                    arr, ox, oy, sw, sh = grabbed
                    mp_img = mp.Image(image_format=mp.ImageFormat.SRGB, data=arr)
                    res = await asyncio.to_thread(landmarker.detect, mp_img)
                    total = 0
                    anchor_x = ox + sw * 0.5
                    anchor_y = max(36.0, oy + 54.0)
                    if res and res.hand_landmarks:
                        for i, lms in enumerate(res.hand_landmarks):
                            hand_label = "Right"
                            if res.handedness and i < len(res.handedness) and res.handedness[i]:
                                hand_label = res.handedness[i][0].category_name or "Right"
                            total += count_fingers_from_landmarks(lms, hand_label)
                        first_lm = res.hand_landmarks[0]
                        top_y = min(float(p.y) for p in first_lm)
                        mid_x = sum(float(p.x) for p in first_lm) / len(first_lm)
                        anchor_x = ox + mid_x * sw
                        anchor_y = max(30.0, oy + top_y * sh - 46.0)
                    stable = debouncer.push(total)
                    text = str(stable)
                    now = time.monotonic()
                    if text != last_sent_text or (now - last_heartbeat) >= 0.45:
                        last_sent_text = text
                        last_heartbeat = now
                        await self._push_overlay(kind=2, overlay_id=oid, x=anchor_x, y=anchor_y, w=56.0, h=38.0, rgba=rgba, text=text)
            except asyncio.CancelledError:
                raise
            except Exception:
                pass
            await asyncio.sleep(0.025)  # ~40fps hand tracking

    async def _run_semantic_watch(self, oid: str, opts: dict[str, Any]) -> None:
        instruction = str(opts.get("instruction") or "Report concise screen status").strip()
        col_name = str(opts.get("color") or "white").strip().lower()
        rgba = COLOR_RGBA.get(col_name, COLOR_RGBA["white"])
        pos_x = float(opts.get("x") or 960.0)
        pos_y = float(opts.get("y") or 96.0)
        prev_bytes: bytes | None = None
        last_text: str | None = None

        while True:
            try:
                f = self.s.ring.newest()
                if f is not None:
                    with Image.open(BytesIO(f.jpeg)) as im:
                        thumb = im.convert("RGB").resize((160, 90)).tobytes()
                    changed = prev_bytes is None or (
                        sum(abs(a - b) for a, b in zip(thumb, prev_bytes)) / max(1, len(thumb)) > 1.8
                    )
                    if changed and self.vision_fn is not None:
                        prev_bytes = thumb
                        prompt = (
                            f"Task: {instruction}\n"
                            "Return ONLY the concise value (1-4 words max, or a bare number/percentage). No punctuation filler."
                        )
                        val = (await self.vision_fn(f, prompt, max_tokens=256)).strip()[:40]
                        if val and val != last_text:
                            last_text = val
                            await self._push_overlay(kind=2, overlay_id=oid, x=pos_x, y=pos_y, w=120.0, h=38.0, rgba=rgba, text=val)
            except asyncio.CancelledError:
                raise
            except Exception:
                pass
            await asyncio.sleep(0.75)
