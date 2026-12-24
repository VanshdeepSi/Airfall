from freefall.live.lasso import unpack


def test_ordered_physical_selection_and_crops():
    packet = {
        "cursor_point": [-38, 52],
        "regions": [
            {"rect": [-600, 8, 51, 42], "jpeg": "YQ==", "ocr": "source", "windows": []},
            {"rect": [1, -2, 1, 1], "jpeg": "Yg==", "ocr": "target", "windows": []},
        ],
    }
    data, frames = unpack(packet, 2.0)
    assert data["region_A"]["ocr"] == "source"
    assert data["region_B"]["ocr"] == "target"
    assert data["cursor_point"] == [-38, 52]
    assert "jpeg" not in data["region_A"]
    assert [(f.label, f.jpeg, f.width) for f in frames] == [("region_A", b"a", 51), ("region_B", b"b", 1)]
