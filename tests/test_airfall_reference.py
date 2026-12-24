import asyncio
import base64
from io import BytesIO
from types import SimpleNamespace
from unittest.mock import AsyncMock, Mock

import pytest
from PIL import Image

from freefall.live import local_commands, reference, skill_compiler
from freefall.live.agent import LiveAgent
from freefall.live.autonomous import AutonomousExecutor
from freefall.live.base import LiveEvent
from freefall.live.resolve import Resolver
from freefall.server.session import Session
from freefall.config import Config
from freefall.live.grounding import Grounder3Tier, patch_diff_ratio
from freefall.memory.store import MemoryStore
from freefall.providers.gemini import GeminiProvider, ProviderError
from freefall.types import Frame, Message


def session(tmp_path):
    return SimpleNamespace(
        owner=True,
        stopping=False,
        private_capture=False,
        frames_held=None,
        guard_tripped=lambda: False,
        turn_busy=lambda: False,
        request=AsyncMock(return_value=True),
        emit=AsyncMock(),
        label=AsyncMock(),
        clock=SimpleNamespace(now=lambda: 1),
        cfg=SimpleNamespace(provider="gemini:test"),
        memory_store=MemoryStore(tmp_path / "memory.db"),
    )


def test_command_matching_is_local_and_conservative():
    sk = dict(id=1, compile_version=1, app_process="powerpnt", trigger_phrases=["Go to slide 4"])
    for prompt in ["Go to slide 4", "Please show the fourth slide!", "Airfall, can you jump to slide 4?"]:
        assert skill_compiler.match([sk], prompt, "powerpnt") == (sk, {})
    for prompt in ["go to slide 5", "skip slide 4", "don't show the fourth slide", "open tab 4"]:
        assert not skill_compiler.match([sk], prompt, "powerpnt")
    assert not skill_compiler.match([sk], "go to slide 4", "chrome")
    assert not skill_compiler.match([sk, dict(sk, id=2)], "go to slide 4", "powerpnt")
    sk["trigger_phrases"] = ["write {{text}}"]
    assert skill_compiler.match([sk], "please write A   B!", "powerpnt")[1] == {"text": "A   B!"}


@pytest.mark.parametrize(
    "url",
    [
        "http://youtu.be/01234567890",
        "https://youtu.be.example.org/01234567890",
        "file:///video.mp4",
        "https://youtube.com@example.org/watch?v=01234567890",
        "https://youtube.com/watch?v=abc",
        "https://youtube.com/watch?v=01234567890&v=09876543210",
    ],
)
def test_bad_video_sources(url):
    assert reference.youtube(url) is None


def test_parse_research():
    assert reference.parse("Airfall, search the web for changing Excel chart colors") == (
        "web",
        "changing Excel chart colors",
    )
    assert reference.parse("search the web for a tutorial") == ("web", "a tutorial")
    assert reference.parse("type /web example") is None
    assert reference.parse("don't search the web for this") is None
    assert reference.youtube("https://youtu.be/01234567890?si=remove") == (
        "https://www.youtube.com/watch?v=01234567890"
    )


def test_gemini_reference_payload_and_grounding(monkeypatch):
    provider = GeminiProvider("gemini-test", "mock", "https://provider.invalid")
    candidate = {
        "finishReason": "STOP",
        "content": {"parts": [{"thought": True, "text": "private"}, {"text": "Choose Insert."}]},
        "groundingMetadata": {
            "groundingChunks": [{"web": {"uri": "javascript:ignored"}}, {"web": {"uri": "https://example.org/support"}}]
        },
    }
    http = Mock(post=AsyncMock(return_value=Mock(status_code=200, json=lambda: {"candidates": [candidate]})))
    monkeypatch.setattr("freefall.providers._http.client", lambda _: http)
    messages = [Message("user", "How do I add a chart?")]
    assert asyncio.run(provider.reference(messages)) == ("Choose Insert.", ["https://example.org/support"])
    payload = http.post.await_args.kwargs["json"]
    assert payload["tools"] == [{"google_search": {}}]
    assert payload["contents"][0]["parts"] == [{"text": messages[0].content}]
    candidate.pop("groundingMetadata")
    with pytest.raises(ProviderError):
        asyncio.run(provider.reference(messages))
    url = "https://www.youtube.com/watch?v=01234567890"
    assert asyncio.run(provider.reference(messages, url)) == ("Choose Insert.", [url])
    payload = http.post.await_args.kwargs["json"]
    assert "tools" not in payload and payload["contents"][0]["parts"][0] == {"fileData": {"fileUri": url}}


def test_reference_commands_never_replay_as_skills(tmp_path, monkeypatch):
    s = session(tmp_path)
    provider = GeminiProvider("gemini-test", "mock", "https://provider.invalid")
    provider.reference = AsyncMock(return_value=('Select "Chart".\npress return', ["https://example.org"]))
    shell = SimpleNamespace(
        available=True, uia_manifest=AsyncMock(return_value={"manifest": {"elements": [{"name": "Chart"}]}})
    )
    monkeypatch.setattr(local_commands, "ShellClient", lambda: shell)
    monkeypatch.setattr(reference, "get_provider", lambda *_: provider)

    async def run(text):
        assert await local_commands.route(s, text)
        await s.job
        return s.emit.await_args.kwargs["text"]

    assert "Visible now · Chart" in asyncio.run(run("/web Excel chart"))
    assert "Saved locally" in asyncio.run(run("/save-guide Charts"))
    assert "already taken" in asyncio.run(run("/save-guide charts"))
    assert "press return" in asyncio.run(run("/guide Charts"))
    assert "charts" in asyncio.run(run("/guide"))
    assert s.memory_store.list_learned_skills() == []
    assert "press return" not in s.memory_store.format_recall_prompt("excel", "charts")
    assert "Removed" in asyncio.run(run("/forget-guide charts"))
    assert s.memory_store.guide_names() == []
    provider.reference.assert_awaited_once()
    s.memory_store.close()


def test_lasso_only_and_privacy_after_confirmation(tmp_path, monkeypatch):
    s = session(tmp_path)
    received = []

    async def stream(messages, *, images, max_tokens):
        received.extend(images)
        yield "Choose Insert."

    provider = SimpleNamespace(name="local:test", supports_images=True, stream=stream)
    monkeypatch.setattr(reference, "get_provider", lambda *_: provider)
    packet = {"ok": True, "regions": [{"rect": [0, 0, 3, 3], "jpeg": base64.b64encode(b"crop")}]}
    shell = SimpleNamespace(available=True, native=AsyncMock(return_value=packet))
    s.request.return_value = False
    asyncio.run(reference.run(s, shell, "image", "What is this?"))
    shell.native.assert_not_called()
    s.request.return_value = True
    asyncio.run(reference.run(s, shell, "image", "What is this?"))
    assert [f.jpeg for f in received] == [b"crop"]

    async def block(*args, **kwargs):
        s.frames_held = "sensitive"
        return True

    s.request.side_effect = block
    asyncio.run(reference.run(s, shell, "image", "What is this?"))
    s.private_capture = True
    assert asyncio.run(local_commands.route(s, "/web find this"))
    shell.native.assert_awaited_once_with("lasso/take")
    assert len(received) == 1
    s.memory_store.close()


def test_cancel_while_waiting_for_reference(tmp_path, monkeypatch):
    s = session(tmp_path)
    provider = GeminiProvider("gemini-test", "mock", "https://provider.invalid")
    monkeypatch.setattr(reference, "get_provider", lambda *_: provider)

    async def run():
        started = asyncio.Event()

        async def wait(*args):
            started.set()
            await asyncio.Event().wait()

        provider.reference = wait
        await local_commands.route(s, "/web Excel chart")
        await asyncio.wait_for(started.wait(), 1)
        s.job.cancel()
        with pytest.raises(asyncio.CancelledError):
            await s.job
        assert s.pending_guide is None
        s.emit.assert_not_called()

    asyncio.run(run())
    s.memory_store.close()


def jpeg(width=420):
    out = BytesIO()
    Image.new("RGB", (width, 420)).save(out, "JPEG")
    return out.getvalue()


@pytest.mark.parametrize(
    "reply",
    [
        None,
        "no C4 here",
        "A1 or B2",
        "maybe 10 20",
        "null",
        "{}",
        "timeout",
        '{"x":-1,"y":10}',
        '{"x":999,"y":0}',
        '{"x":true,"y":3}',
        '{"x":NaN,"y":42}',
        '{"cell":"Z9"}',
    ],
)
def test_zoom_does_not_guess(reply):
    async def stream(*args, **kwargs):
        if reply == "timeout":
            raise TimeoutError
        yield reply

    crop = dict(jpeg_base64=base64.b64encode(jpeg()), crop_phys_x=-920, crop_phys_y=180, crop_w=420, crop_h=420)
    shell = SimpleNamespace(available=True, capture_crop=AsyncMock(return_value={"ok": True, "crop": crop}))
    s = SimpleNamespace(ring=SimpleNamespace(newest=lambda: None))
    g = Grounder3Tier(s, shell, grounder_provider=SimpleNamespace(stream=stream) if reply else None)
    assert asyncio.run(g.zoom_ground_physical(500, 500, "Save")) is None


def test_queued_input_stops_after_unverified_click(tmp_path, monkeypatch):
    monkeypatch.setenv("APPDATA", str(tmp_path))

    async def test():
        s = Session(Config(provider="fake:scripted", decider="local"), ws=None)
        s.mode, s.owner, s.consent = "drive", True, True
        backend = SimpleNamespace(send_tool_result=AsyncMock())
        agent = LiveAgent(s, backend, Resolver(None, None, s.ring.newest), None)
        agent.shell = SimpleNamespace(available=True)
        agent.tool_click = AsyncMock(return_value={"ok": True, "verified": False, "outcome": "NO_CHANGE"})
        agent.tool_type_text = AsyncMock(return_value={"ok": True})
        await asyncio.gather(
            agent._tool(LiveEvent("tool_call", name="click", call_id="1", args={"target": "Save"})),
            agent._tool(LiveEvent("tool_call", name="type_text", call_id="2", args={"text": "never sent"})),
        )
        assert agent.awaiting_direction
        agent.tool_type_text.assert_not_called()
        s.memory_store.close()

    asyncio.run(test())


def test_local_skill_before_planner(tmp_path, monkeypatch):
    s = session(tmp_path)
    s.mode = "drive"
    s.memory_store.save_learned_skill(
        name="Go to slide 4", app_process="powerpnt", steps=[{"action": "com_goto_slide", "slide": 4}]
    )
    agent = SimpleNamespace(s=s, _guide_refusal=lambda _: None)
    manifest = {"process": "powerpnt.exe"}
    grounder = SimpleNamespace(fetch_manifest=AsyncMock(return_value=manifest))
    executor = AutonomousExecutor(agent, memory=s.memory_store, grounder3=grounder)
    executor._planner_provider = Mock(side_effect=AssertionError("planner should not be called"))
    replay = AsyncMock(return_value={"ok": True})
    monkeypatch.setattr(local_commands, "replay", replay)
    assert asyncio.run(executor.run_goal("Please show the fourth slide"))["ok"]
    replay.assert_awaited_once()
    s.memory_store.close()


def test_no_evidence_is_not_success():
    assert patch_diff_ratio(b"bad", jpeg(), (10, 10)) is None
    assert patch_diff_ratio(jpeg(120), jpeg(), (10, 10)) is None
    s = SimpleNamespace(ring=SimpleNamespace(newest=lambda: None))
    g = Grounder3Tier(s, SimpleNamespace(available=False))
    result = asyncio.run(
        g.verify_click_outcome(pre_frame=None, pre_manifest=None, click_frame_px=None, intent="Save", app_id="editor")
    )
    assert not result["verified"] and result["outcome"] == "UNVERIFIED"
    recorder = skill_compiler.Recorder()
    recorder.observe({"action": "hotkey", "keys": ["return"]}, {}, {"ok": True, **result})
    assert not recorder.valid
    assert LiveAgent.select_text_match([{"score": 0.3}]) is None
    choices = [dict(score=1, phys_x=0, phys_y=y) for y in (30, 70)]
    assert LiveAgent.select_text_match(choices) is None
    assert LiveAgent.select_text_match(choices, "last") == choices[1]


@pytest.mark.parametrize("outcome", ["NO_CHANGE", "WRONG_TARGET", "UNVERIFIED", "ERROR"])
def test_uncertain_action_stops_planner(outcome):
    async def stream(*args, **kwargs):
        yield '{"action":"click_element","id":1}'

    s = SimpleNamespace(mode="drive", ring=SimpleNamespace(newest=lambda: Frame(jpeg(), 420, 420, 1.0)))
    agent = SimpleNamespace(
        s=s,
        _guide_refusal=lambda _: None,
        _fast_vision_provider=lambda: SimpleNamespace(stream=stream),
        tool_click_element=AsyncMock(return_value={"ok": True, "outcome": outcome}),
    )
    executor = AutonomousExecutor(agent)
    result = asyncio.run(executor.run_goal("Find Save and click it"))
    assert result["paused"] and not result["ok"]
    agent.tool_click_element.assert_awaited_once()
    assert not executor.running


def test_hotkey_in_drive_mode_succeeds_without_locking_next_task(tmp_path, monkeypatch):
    monkeypatch.setenv("APPDATA", str(tmp_path))

    async def test():
        s = Session(Config(provider="fake:scripted", decider="local"), ws=None)
        s.mode, s.owner, s.consent = "drive", True, True
        backend = SimpleNamespace(send_tool_result=AsyncMock(), send_frame=AsyncMock())
        agent = LiveAgent(s, backend, Resolver(None, None, s.ring.newest), None)
        agent.shell = SimpleNamespace(available=True)
        agent._run_batch = AsyncMock(return_value={"ok": True, "done": ["press ctrl+c (ok)"]})
        agent.tool_type_text = AsyncMock(return_value={"ok": True, "done": ["type \"hi\" (ok)"]})

        await agent._tool(LiveEvent("tool_call", name="hotkey", call_id="h1", args={"keys": ["ctrl", "c"]}))
        assert not agent.awaiting_direction
        first_reply = backend.send_tool_result.await_args_list[0].args[2]
        assert first_reply["ok"] is True

        await agent._tool(LiveEvent("tool_call", name="type_text", call_id="t1", args={"text": "hi"}))
        agent.tool_type_text.assert_awaited_once_with(text="hi")
        second_reply = backend.send_tool_result.await_args_list[1].args[2]
        assert second_reply["ok"] is True
        s.memory_store.close()

    asyncio.run(test())


def test_new_voice_turn_and_typed_text_clear_pause_and_local_turn(tmp_path, monkeypatch):
    import json

    monkeypatch.setenv("APPDATA", str(tmp_path))

    async def test():
        s = Session(Config(provider="fake:scripted", decider="local"), ws=None)
        s.mode, s.owner, s.consent = "drive", True, True
        backend = SimpleNamespace(send_tool_result=AsyncMock(), send_frame=AsyncMock(), send_text=AsyncMock())
        agent = LiveAgent(s, backend, Resolver(None, None, s.ring.newest), None)
        agent.shell = SimpleNamespace(available=True)
        agent.awaiting_direction = True
        agent._local_turn = True
        s.live = agent

        await agent._on_event(LiveEvent("activity", active=True))
        assert not agent.awaiting_direction
        assert not agent._local_turn

        agent.tool_type_text = AsyncMock(return_value={"ok": True, "done": ["ok"]})
        await agent._tool(LiveEvent("tool_call", name="type_text", call_id="t2", args={"text": "next"}))
        assert backend.send_tool_result.await_args.args[2]["ok"] is True

        agent.awaiting_direction = True
        agent._local_turn = True
        await agent._on_event(LiveEvent("turn_complete"))
        await agent._on_event(LiveEvent("transcript_in", text="open notepad", final=False))
        assert not agent.awaiting_direction
        assert not agent._local_turn

        agent.awaiting_direction = True
        agent._local_turn = True
        monkeypatch.setattr("freefall.live.local_commands.route", AsyncMock(return_value=False))
        await s.receive(json.dumps({"type": "input.text.append", "data": {"text": "do next task"}}))
        assert not agent.awaiting_direction
        assert not agent._local_turn
        s.memory_store.close()

    asyncio.run(test())


def test_verify_click_outcome_waits_for_post_click_frame():
    def solid(rgb):
        out = BytesIO()
        Image.new("RGB", (420, 420), rgb).save(out, "JPEG")
        return out.getvalue()

    async def test():
        from freefall.capture.ring import FrameRing

        ring = FrameRing(4)
        pre = ring.push(Frame(solid((0, 0, 0)), 420, 420, 1.0))

        async def push_later():
            await asyncio.sleep(0.32)
            ring.push(Frame(solid((255, 255, 255)), 420, 420, 2.0))

        pusher = asyncio.create_task(push_later())
        s = SimpleNamespace(ring=ring)
        g = Grounder3Tier(s, SimpleNamespace(available=False))
        res = await g.verify_click_outcome(
            pre_frame=pre,
            pre_manifest=None,
            click_frame_px=(210, 210),
            intent="Button",
            app_id="editor",
        )
        await pusher
        assert res["verified"] is True
        assert res["outcome"] == "OK"

    asyncio.run(test())
