"""3-Tier Deterministic Grounding Engine for Airfall.

Tier 1: Native Rust UIA subtree manifest (<50ms) + Set-of-Marks `[1]..[N]` + `click_element` / `type_into_element`.
Tier 2: Native 1:1 physical-resolution 420x420 DXGI crop + subtle 10x10 (`A1`..`J10`) grid zoom (never upscaled).
Tier 3: 250ms post-click visual & UIA delta verification with instant `Esc` undo & `AttemptLog` target blocking.
"""

from __future__ import annotations

import asyncio
import base64
import json
import re
from io import BytesIO
from typing import Any

from PIL import Image, ImageChops, ImageDraw, ImageFont

from ..providers.base import Message
from .shell_client import ShellClient

_CELL_RE = re.compile(r"\b([A-Ja-j])\s*(10|[1-9])\b")
_XY_RE = re.compile(r"(-?\d+(?:\.\d+)?)\s*[, ]\s*(-?\d+(?:\.\d+)?)")


def grid_cell_to_crop_px(cell: str, crop_w: int = 420, crop_h: int = 420) -> tuple[float, float] | None:
    """Convert an `A1`..`J10` 10x10 grid cell to its exact center pixel inside the crop."""
    m = _CELL_RE.search((cell or "").strip())
    if not m:
        return None
    col = ord(m.group(1).upper()) - ord("A")  # 0..9 across X
    row = int(m.group(2)) - 1  # 0..9 across Y
    if not (0 <= col <= 9 and 0 <= row <= 9):
        return None
    return ((col + 0.5) * (crop_w / 10.0), (row + 0.5) * (crop_h / 10.0))


def crop_to_virtual_desktop(
    crop_x: float,
    crop_y: float,
    crop_phys_origin: tuple[int, int],
    *,
    virtual_origin: tuple[int, int] = (0, 0),
    dpi_scale: float = 1.0,
    input_is_logical: bool = False,
    bounds_phys: tuple[int, int, int, int] | None = None,
) -> tuple[int, int]:
    """Convert crop-local coordinates back into exact global virtual desktop physical pixels.

    On a PerMonitorV2 Airfall shell, 1:1 physical crops already encode raw monitor pixels, so
    `input_is_logical=False` adds directly to `crop_phys_origin` invariant to DPI scaling.
    When an upstream step passes logical DIP crop offsets, `dpi_scale` scales accurately.
    Always handles negative multi-monitor `virtual_origin` values cleanly.
    """
    scale = float(dpi_scale) if (input_is_logical and dpi_scale and dpi_scale > 0) else 1.0
    gx = float(crop_phys_origin[0]) + float(crop_x) * scale
    gy = float(crop_phys_origin[1]) + float(crop_y) * scale
    if bounds_phys is not None:
        bx, by, bw, bh = bounds_phys
        gx = max(float(bx), min(float(bx + max(1, bw) - 1), gx))
        gy = max(float(by), min(float(by + max(1, bh) - 1), gy))
    else:
        vx, vy = virtual_origin
        gx = max(float(vx) - 16384.0, gx)
        gy = max(float(vy) - 16384.0, gy)
    return (int(round(gx)), int(round(gy)))


def virtual_to_norm1000(
    phys_x: float,
    phys_y: float,
    origin_x: float,
    origin_y: float,
    width: float,
    height: float,
) -> tuple[int, int]:
    w = max(1.0, float(width))
    h = max(1.0, float(height))
    nx = int(round(((float(phys_x) - float(origin_x)) / w) * 1000.0))
    ny = int(round(((float(phys_y) - float(origin_y)) / h) * 1000.0))
    return (max(0, min(999, nx)), max(0, min(999, ny)))


def draw_10x10_grid(crop_jpeg: bytes) -> bytes:
    """Draw a subtle 10x10 (`A`..`J`, `1`..`10`) calibration grid over a 1:1 physical crop."""
    with Image.open(BytesIO(crop_jpeg)) as im:
        img = im.convert("RGBA")
        overlay = Image.new("RGBA", img.size, (0, 0, 0, 0))
        d = ImageDraw.Draw(overlay)
        w, h = img.size
        font = ImageFont.load_default()
        for idx in range(1, 10):
            x = int(round(idx * w / 10.0))
            y = int(round(idx * h / 10.0))
            d.line([(x, 0), (x, h)], fill=(255, 255, 255, 64), width=1)
            d.line([(0, y), (w, y)], fill=(255, 255, 255, 64), width=1)
        for col in range(10):
            cx = int(round((col + 0.5) * w / 10.0))
            lbl = chr(ord("A") + col)
            d.rectangle([(cx - 8, 2), (cx + 8, 15)], fill=(12, 13, 16, 175))
            d.text((cx - 3, 2), lbl, fill=(248, 250, 252, 235), font=font)
        for row in range(10):
            cy = int(round((row + 0.5) * h / 10.0))
            lbl = str(row + 1)
            d.rectangle([(2, cy - 7), (20, cy + 7)], fill=(12, 13, 16, 175))
            d.text((4, cy - 6), lbl, fill=(248, 250, 252, 235), font=font)
        merged = Image.alpha_composite(img, overlay).convert("RGB")
        buf = BytesIO()
        merged.save(buf, "JPEG", quality=92)
        return buf.getvalue()


def render_som_frame(frame_jpeg: bytes, manifest: dict[str, Any], *, max_marks: int = 85) -> bytes:
    """Render clean numbered `[1]..[N]` Set-of-Marks badges onto a copy of `frame_jpeg`."""
    elements = manifest.get("elements") or []
    if not elements:
        return frame_jpeg
    vw = max(1, int(manifest.get("virtual_w") or 1920))
    vh = max(1, int(manifest.get("virtual_h") or 1080))
    vx = int(manifest.get("virtual_origin_x") or 0)
    vy = int(manifest.get("virtual_origin_y") or 0)
    with Image.open(BytesIO(frame_jpeg)) as im:
        img = im.convert("RGB")
        d = ImageDraw.Draw(img)
        fw, fh = img.size
        sx = fw / vw
        sy = fh / vh
        font = ImageFont.load_default()
        for el in elements[:max_marks]:
            eid = el.get("id")
            if eid is None:
                continue
            ex = int(round((el.get("x", 0) - vx) * sx))
            ey = int(round((el.get("y", 0) - vy) * sy))
            ew = max(4, int(round(el.get("w", 0) * sx)))
            eh = max(4, int(round(el.get("h", 0) * sy)))
            if ex >= fw or ey >= fh or ex + ew <= 0 or ey + eh <= 0:
                continue
            tag = str(eid)
            tw = 7 * len(tag) + 6
            th = 13
            tx = max(0, min(fw - tw - 1, ex))
            ty = max(0, min(fh - th - 1, ey - th if ey >= th + 2 else ey))
            d.rectangle([(ex, ey), (min(fw - 1, ex + ew), min(fh - 1, ey + eh))], outline=(245, 158, 11), width=1)
            d.rectangle([(tx, ty), (tx + tw, ty + th)], fill=(12, 13, 16), outline=(248, 250, 252), width=1)
            d.text((tx + 3, ty + 1), tag, fill=(248, 250, 252), font=font)
        buf = BytesIO()
        img.save(buf, "JPEG", quality=86)
        return buf.getvalue()


def format_uia_manifest_text(manifest: dict[str, Any] | None, *, max_items: int = 90) -> str:
    if not manifest:
        return "No active UIA manifest available."
    proc = manifest.get("process") or "unknown"
    title = manifest.get("title") or ""
    dpi = manifest.get("dpi_scale") or 1.0
    mid = manifest.get("manifest_id") or 0
    srect = manifest.get("scroll_rect")
    header = f"Manifest #{mid} | App: {proc} | Title: {title!r} | DPI: {dpi:.2f}"
    if srect:
        header += f" | scroll_rect={srect}"
    lines = [header]
    for el in (manifest.get("elements") or [])[:max_items]:
        eid = el.get("id")
        role = el.get("role") or "control"
        name = (el.get("name") or "").replace("\n", " ")[:70]
        aid = (el.get("automation_id") or "").replace("\n", " ")[:40]
        val = el.get("value")
        x, y, w, h = el.get("x", 0), el.get("y", 0), el.get("w", 0), el.get("h", 0)
        part = f"[{eid}] {role}"
        if name:
            part += f" {name!r}"
        if aid and aid.lower() != name.lower():
            part += f" (id={aid})"
        if val is not None and val != "":
            part += f" val={str(val)[:30]!r}"
        part += f" @ ({x},{y},{w},{h})"
        lines.append(part)
    return "\n".join(lines)


def patch_diff_ratio(img_a_jpeg: bytes, img_b_jpeg: bytes, center_px: tuple[int, int], half: int = 80) -> float:
    """Compute mean normalized pixel difference inside a `2*half x 2*half` patch around `center_px`."""
    try:
        with Image.open(BytesIO(img_a_jpeg)) as ia, Image.open(BytesIO(img_b_jpeg)) as ib:
            if ia.size != ib.size:
                return 1.0
            w, h = ia.size
            cx = max(0, min(w - 1, int(center_px[0])))
            cy = max(0, min(h - 1, int(center_px[1])))
            box = (max(0, cx - half), max(0, cy - half), min(w, cx + half), min(h, cy + half))
            pa = ia.convert("RGB").crop(box)
            pb = ib.convert("RGB").crop(box)
            diff = ImageChops.difference(pa, pb)
            data = diff.tobytes()
            if not data:
                return 0.0
            changed = sum(1 for b in data if b > 18)
            return changed / len(data)
    except Exception:
        return 1.0


class Grounder3Tier:
    """Coordinates Tier 1 UIA SoM, Tier 2 1:1 physical crop zoom, and Tier 3 post-click recovery."""

    def __init__(self, session, shell: ShellClient, *, attempt_log=None, grounder_provider=None) -> None:
        self.s = session
        self.shell = shell
        self.attempt_log = attempt_log
        self.grounder_provider = grounder_provider
        self.last_manifest: dict[str, Any] | None = None

    async def fetch_manifest(self) -> dict[str, Any] | None:
        if self.shell.available:
            res = await self.shell.uia_manifest()
            if res.get("ok") and isinstance(res.get("manifest"), dict):
                self.last_manifest = res["manifest"]
                return self.last_manifest
        return None

    async def zoom_ground_physical(
        self,
        approx_x_norm: float,
        approx_y_norm: float,
        target_desc: str,
        *,
        provider=None,
    ) -> tuple[int, int] | None:
        """Tier 2: capture a 1:1 physical 420x420 DXGI crop + A1..J10 grid and resolve physical coords."""
        frame = self.s.ring.newest()
        fw, fh = (frame.width, frame.height) if frame is not None else (None, None)
        crop_res = await self.shell.capture_crop(
            approx_x_norm,
            approx_y_norm,
            coord_space="norm1000",
            size=420,
            frame_w=fw,
            frame_h=fh,
        )
        if not crop_res.get("ok") or not isinstance(crop_res.get("crop"), dict):
            return None
        c = crop_res["crop"]
        raw_jpeg = base64.b64decode(c["jpeg_base64"])
        gridded = draw_10x10_grid(raw_jpeg)

        prov = provider or self.grounder_provider
        crop_w = int(c.get("crop_w") or 420)
        crop_h = int(c.get("crop_h") or 420)
        local_x: float = crop_w * 0.5
        local_y: float = crop_h * 0.5

        if prov is not None:
            prompt = (
                f"This is a 1:1 native-resolution {crop_w}x{crop_h} crop with a 10x10 grid (columns A-J left-to-right, rows 1-10 top-to-bottom).\n"
                f"Locate the EXACT clickable center of: {target_desc}\n"
                'Reply strictly as JSON: {"cell": "E5"} or {"x": 210, "y": 210} inside this crop.'
            )
            try:
                from ..types import Frame

                chunks = []
                async for tok in prov.stream(
                    [Message("system", "Precision UI grid locator."), Message("user", prompt)],
                    images=[Frame(gridded, crop_w, crop_h, 0.0)],
                    max_tokens=128,
                ):
                    chunks.append(tok)
                raw = "".join(chunks).strip()
                parsed = None
                try:
                    m_obj = re.search(r"\{.*\}", raw, re.DOTALL)
                    if m_obj:
                        parsed = json.loads(m_obj.group(0))
                except Exception:
                    parsed = None
                if isinstance(parsed, dict):
                    if "cell" in parsed and (pt := grid_cell_to_crop_px(str(parsed["cell"]), crop_w, crop_h)):
                        local_x, local_y = pt
                    elif "x" in parsed and "y" in parsed:
                        local_x = max(0.0, min(float(crop_w - 1), float(parsed["x"])))
                        local_y = max(0.0, min(float(crop_h - 1), float(parsed["y"])))
                elif pt := grid_cell_to_crop_px(raw, crop_w, crop_h):
                    local_x, local_y = pt
                elif m_xy := _XY_RE.search(raw):
                    local_x = max(0.0, min(float(crop_w - 1), float(m_xy.group(1))))
                    local_y = max(0.0, min(float(crop_h - 1), float(m_xy.group(2))))
            except Exception:
                pass

        mon_w = int(c.get("monitor_w") or 0)
        mon_h = int(c.get("monitor_h") or 0)
        bounds_phys = (
            (int(c.get("monitor_origin_x") or 0), int(c.get("monitor_origin_y") or 0), mon_w, mon_h)
            if mon_w > 0 and mon_h > 0
            else None
        )
        return crop_to_virtual_desktop(
            local_x,
            local_y,
            (int(c["crop_phys_x"]), int(c["crop_phys_y"])),
            virtual_origin=(int(c.get("virtual_origin_x") or 0), int(c.get("virtual_origin_y") or 0)),
            dpi_scale=float(c.get("dpi_scale") or 1.0),
            input_is_logical=False,
            bounds_phys=bounds_phys,
        )

    async def verify_click_outcome(
        self,
        *,
        pre_frame,
        pre_manifest: dict[str, Any] | None,
        click_frame_px: tuple[int, int] | None,
        intent: str,
        app_id: str,
        element_id: int | None = None,
        coords_phys: tuple[float, float] | None = None,
        target_label: str = "",
    ) -> dict[str, Any]:
        """Tier 3: wait 250ms, verify region diff & manifest change, undo accidental popup on mismatch."""
        await asyncio.sleep(0.25)
        post_frame = self.s.ring.newest()
        post_manifest = await self.fetch_manifest()

        title_pre = (pre_manifest or {}).get("title") or ""
        title_post = (post_manifest or {}).get("title") or ""
        els_pre = len((pre_manifest or {}).get("elements") or [])
        els_post = len((post_manifest or {}).get("elements") or [])

        diff = 1.0
        if pre_frame is not None and post_frame is not None and click_frame_px is not None:
            diff = patch_diff_ratio(pre_frame.jpeg, post_frame.jpeg, click_frame_px, half=85)

        outcome = "OK"
        undo_sent = False
        reason = ""

        # Detect obvious wrong popup/panel mismatch (e.g., Search or Video Call opened instead of Voice Call).
        intent_l = (intent or target_label or "").lower()
        new_titles = {
            str(e.get("name") or "").lower()
            for e in ((post_manifest or {}).get("elements") or [])
            if e.get("name")
        } - {
            str(e.get("name") or "").lower()
            for e in ((pre_manifest or {}).get("elements") or [])
            if e.get("name")
        }
        if "voice call" in intent_l or "audio call" in intent_l:
            if any("video" in t and "call" in t and "end" in t for t in new_titles):
                outcome = "WRONG_TARGET"
                reason = "video call started instead of voice call"
            elif any("search" in t for t in new_titles) and not any("call" in t for t in new_titles):
                outcome = "WRONG_TARGET"
                reason = "search panel opened instead of voice call"
        elif "video call" in intent_l and any("audio" in t and "end" in t for t in new_titles):
            outcome = "WRONG_TARGET"
            reason = "audio call started instead of video call"

        if outcome == "OK" and pre_frame is not None and post_frame is not None:
            if diff < 0.008 and title_pre == title_post and abs(els_post - els_pre) <= 1 and not new_titles:
                outcome = "NO_CHANGE"
                reason = "screen pixels and UIA state did not change after click"

        if outcome == "WRONG_TARGET":
            try:
                await self.s.live_act(["press escape"])
                undo_sent = True
            except Exception:
                pass

        if self.attempt_log is not None:
            self.attempt_log.record(
                app_id=app_id,
                window_title=title_pre or title_post,
                action="click_element" if element_id is not None else "click",
                element_id=element_id,
                coords=coords_phys,
                target_label=target_label or intent,
                outcome=outcome,
                user_feedback=reason,
            )

        return {
            "verified": outcome == "OK",
            "outcome": outcome,
            "reason": reason,
            "diff": round(diff, 4),
            "undo_sent": undo_sent,
        }
