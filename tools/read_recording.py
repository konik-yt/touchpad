"""Sums up a recording made with `touchpad record`.

Usage: python tools/read_recording.py recording.txt
"""

import collections
import statistics
import sys

# A click belongs to the last touch that ended at most this long before it.
CLICK_AFTER_MS = 1000
# Windows can hold a tap's click until the next finger lands. A click this soon after a
# landing belongs to the touch before, because no tap is this short.
LANDING_MS = 30


def read(path):
    """Returns the steps. Each has its touches, keys and moves."""
    size, steps, touch = (0, 0), [], None
    with open(path, encoding="utf-8") as file:
        for line in file:
            kind, *rest = line.split()
            if kind == "pad":
                size = float(rest[1]), float(rest[2])
                continue
            if kind == "raw":
                continue
            at = int(rest[0]) / 1000
            if kind == "step":
                steps.append({"name": rest[1], "touches": [], "keys": 0, "loose": [], "moves": 0})
                continue
            step = steps[-1]
            if kind == "key":
                step["keys"] += 1
            elif kind == "touch":
                pressed = rest[4] == "1"
                contacts = [c.split(",") for c in rest[5:]]
                points = [(float(c[1]), float(c[2])) for c in contacts]
                if contacts and touch is None:
                    touch = {
                        "down": at, "start": points[0], "travel": 0, "fingers": 0,
                        "pressed": False, "palm": False, "events": [], "clicks": 0,
                    }
                    step["touches"].append(touch)
                if touch is None:
                    continue
                touch["up"] = at
                touch["made_up"] = int(rest[1])
                touch["pressed"] |= pressed
                touch["fingers"] = max(touch["fingers"], len(contacts))
                touch["palm"] |= any(c[3] == "0" for c in contacts)
                if len(points) == 1:
                    dx = points[0][0] - touch["start"][0]
                    dy = points[0][1] - touch["start"][1]
                    touch["travel"] = max(touch["travel"], (dx * dx + dy * dy) ** 0.5)
                if not contacts:
                    touch = None
            elif kind == "mouse":
                if rest[2] == "move":
                    step["moves"] += 1
                elif rest[2].endswith("-down"):
                    event = {
                        "at": at, "made": int(rest[1]), "button": rest[2][:-5],
                        "flags": rest[5], "extra": rest[6], "blocked": rest[7] == "1",
                    }
                    owner = owner_of(step["touches"], at, touch)
                    (owner["events"] if owner else step["loose"]).append(event)
            elif kind == "click":
                owner = owner_of(step["touches"], at, touch)
                if owner:
                    owner["clicks"] += 1
    return size, steps


def owner_of(touches, at, current):
    """Returns the touch that made a click, or None."""
    if current and not current["pressed"] and at - current["down"] < LANDING_MS:
        touches = touches[:-1]
    if touches and at - touches[-1]["up"] < CLICK_AFTER_MS:
        return touches[-1]
    return None


def is_tap(touch):
    return (
        touch["up"] - touch["down"] < 300 and touch["travel"] < 2 and touch["fingers"] == 1
        and not touch["pressed"] and not touch["palm"]
    )


def print_bands(size, steps):
    """Shows how close to each edge Windows still turns a tap into a click."""
    print("Taps that made a click, by distance from the nearest edge")
    bands = [0, 0.5, 1, 2, 4, 8, 12]
    print("        " + "".join(f"{f'{low}+ mm':>10}" for low in bands))
    counts = collections.defaultdict(lambda: [0, 0])
    for touch in (t for step in steps for t in step["touches"] if is_tap(t)):
        x, y = touch["start"]
        distance, edge = min(
            (x, "left"), (size[0] - x, "right"), (y, "top"), (size[1] - y, "bottom")
        )
        count = counts[edge, max(b for b in bands if b <= max(distance, 0))]
        count[0] += bool(touch["events"])
        count[1] += 1
    for edge in ("left", "right", "top", "bottom"):
        cells = (counts[edge, band] for band in bands)
        print(f"{edge:8}" + "".join(f"{f'{a} of {b}' if b else '':>10}" for a, b in cells))


def spread(values, digits=0):
    if not values:
        return "none"
    middle = statistics.median(values)
    return f"{min(values):.{digits}f} / {middle:.{digits}f} / {max(values):.{digits}f}"


def main():
    (width, height), steps = read(sys.argv[1])
    print(f"Pad: {width:.0f} by {height:.0f} mm. Three numbers are lowest / median / highest.\n")
    for step in steps:
        touches = step["touches"]
        if not touches:
            continue
        events = [(t, e) for t in touches for e in t["events"]]
        clicked = sum(bool(t["events"]) for t in touches)
        print(f"{step['name']}: {len(touches)} touches, {clicked} made a click")
        edge = [
            min(t["start"][0], width - t["start"][0], t["start"][1], height - t["start"][1])
            for t in touches
        ]
        print(f"  mm from the nearest edge  {spread(edge, 1)}")
        print(f"  ms on the pad             {spread([t['up'] - t['down'] for t in touches])}")
        print(f"  mm moved                  {spread([t['travel'] for t in touches], 1)}")
        gaps = [b["down"] - a["up"] for a, b in zip(touches, touches[1:])]
        print(f"  ms between touches        {spread(gaps)}")
        if events:
            print(f"  ms from lift to click     {spread([e['at'] - t['up'] for t, e in events])}")
            kinds = collections.Counter(
                (e["button"], "blocked" if e["blocked"] else "passed", e["flags"], e["extra"])
                for _, e in events
            )
            for (button, result, flags, extra), count in kinds.items():
                print(f"  {count} {button} clicks {result}, flags {flags}, extra {extra}")
        print(f"  clicks that reached the window: {sum(t['clicks'] for t in touches)}")
        print(
            f"  pressed {sum(t['pressed'] for t in touches)}, "
            f"palms {sum(t['palm'] for t in touches)}, "
            f"several fingers {sum(t['fingers'] > 1 for t in touches)}, "
            f"keys {step['keys']}, pointer moves {step['moves']}, "
            f"clicks without a touch {len(step['loose'])}"
        )
    print()
    print_bands((width, height), steps)


main()
