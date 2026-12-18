"""Unit tests for the deterministic Mistake Firewall and Session.memory_store split."""

from __future__ import annotations

from freefall.config import Config
from freefall.memory import AttemptLog, MemoryStore, MistakeFirewall
from freefall.server.session import Session


def test_mistake_firewall_blocks_by_id_name_and_rel_pos_and_persists(tmp_path):
    db = tmp_path / "memory.db"
    store1 = MemoryStore(db)
    fw1 = MistakeFirewall(store1)
    fix = {"action": "hotkey", "keys": ["ctrl", "g"]}
    rid = fw1.record_rule(
        app_process="POWERPNT.EXE",
        intent_signature="go to slide 30",
        blocked_uia_id="btnWrongNav",
        blocked_uia_name="Slide Show",
        blocked_control_type="button",
        blocked_rel_x=0.50,
        blocked_rel_y=0.20,
        correct_strategy=fix,
        user_note="Use Ctrl+G instead of Slide Show button",
    )
    assert rid > 0
    store1.close()

    # Fresh MemoryStore simulates full app restart
    store2 = MemoryStore(db)
    fw2 = MistakeFirewall(store2)
    rect = (100, 100, 1000, 800)

    # 1. Exact AutomationId match
    d_id = fw2.check("powerpnt.exe", "go to slide 30", {"uia_id": "btnWrongNav"}, window_rect=rect)
    assert d_id.blocked is True
    assert d_id.rule_id == rid
    assert d_id.correct_strategy == fix

    # 2. Exact UIA Name match
    d_name = fw2.check("POWERPNT", "go to slide 30", {"uia_name": "Slide Show", "control_type": "button"}, window_rect=rect)
    assert d_name.blocked is True

    # 3. Within 28px window-relative position (0.50*1000=500 -> +18px = 518)
    d_rel = fw2.check("powerpnt", "go to slide 30", {"phys_x": 100 + 518, "phys_y": 100 + 160}, window_rect=rect)
    assert d_rel.blocked is True

    # 4. Farther than 28px (e.g. +80px) is NOT blocked
    d_far = fw2.check("powerpnt", "go to slide 30", {"phys_x": 100 + 580, "phys_y": 100 + 160}, window_rect=rect)
    assert d_far.blocked is False

    # Hit count persisted across checks
    rules = fw2.list_rules("powerpnt")
    assert rules[0]["hit_count"] == 3

    # Update & delete work cleanly
    assert fw2.update_rule(rid, user_note="Updated rule note") is True
    assert fw2.list_rules("powerpnt")[0]["user_note"] == "Updated rule note"
    assert fw2.delete_rule(rid) is True
    assert fw2.list_rules("powerpnt") == []
    store2.close()


def test_guardrail_2_prevents_overblocking_other_intents_apps_and_common_hotkeys(tmp_path):
    store = MemoryStore(tmp_path / "memory.db")
    fw = MistakeFirewall(store)

    fw.record_rule(
        app_process="powerpnt.exe",
        intent_signature="go to slide",
        blocked_hotkey="ctrl+c",
        blocked_uia_id="btnWrong",
        user_note="Wrong shortcut during slide jump",
    )

    # Same app + matching intent IS blocked
    assert fw.check("powerpnt", "go to slide 30", {"hotkey": "ctrl+c"}).blocked is True
    # Empty active intent NEVER blocks
    assert fw.check("powerpnt", "", {"hotkey": "ctrl+c"}).blocked is False
    # Different intent in SAME app does NOT block Ctrl+C or button
    assert fw.check("powerpnt", "copy selected text", {"hotkey": "ctrl+c"}).blocked is False
    assert fw.check("powerpnt", "export deck pdf", {"uia_id": "btnWrong"}).blocked is False
    # Different app with SAME intent does NOT block
    assert fw.check("chrome", "go to slide 30", {"hotkey": "ctrl+c"}).blocked is False
    assert fw.check("chrome", "go to slide 30", {"uia_id": "btnWrong"}).blocked is False
    # Common shortcuts Ctrl+V / Enter never blocked
    assert fw.check("powerpnt", "go to slide 30", {"hotkey": "ctrl+v"}).blocked is False
    assert fw.check("powerpnt", "go to slide 30", {"hotkey": "enter"}).blocked is False
    store.close()


def test_attempt_log_pending_rejection_pairing():
    log = AttemptLog()
    log.record(
        app_id="POWERPNT.EXE",
        action="click_element",
        element_id=9,
        target_label="Wrong Tab",
        uia_id="tabWrong",
        uia_name="Wrong Tab",
        rel_coords=(0.25, 0.12),
        intent_signature="go to slide 30",
        outcome="OK",
    )
    rej = log.mark_last_rejected("not that tab", app_id="powerpnt")
    assert rej is not None and rej.outcome == "REJECTED"
    consumed = log.consume_pending_rejection()
    assert consumed is rej
    assert log.consume_pending_rejection() is None


def test_session_separates_memory_store_from_prompt_memory_string():
    s = Session(Config(provider="fake:scripted", decider="local", grounder=""), ws=None)
    assert isinstance(s.memory_store, MemoryStore)
    assert isinstance(s.memory, str)
    s.memory_store.close()
