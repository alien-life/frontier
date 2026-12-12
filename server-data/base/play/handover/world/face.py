#!/usr/bin/env python3
"""face.py <slot> X Y [--walk SEC]  (World agent, 2026-10-04)
Turn the slot's player toward the world point (X, Y): the heading is measured by walking forward a moment (position read
over PINE before and after, tools/player_pos.py), the camera is turned with the right stick (harness/ctl.sh press
hold:rs_left / rs_right), three rounds. With --walk SEC it then walks toward the point for SEC seconds. Prints the
remaining angle and the distance. Read-only toward the game's memory; input only through the harness's pad."""
import json
import math
import os
import subprocess
import sys

RE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..")
slot, tx, ty = sys.argv[1], float(sys.argv[2]), float(sys.argv[3])
walk = float(sys.argv[sys.argv.index("--walk") + 1]) if "--walk" in sys.argv else 0.0
sock = subprocess.run(["bash", os.path.join(RE, "harness/pine.sh"), "--slot", slot, "--sockpath"], capture_output=True, text=True).stdout.strip()


def pos():
    out = subprocess.run([sys.executable, os.path.join(RE, "tools/player_pos.py"), "--sock", sock], capture_output=True, text=True).stdout
    return json.loads(out)["position"]


def press(action):
    subprocess.run(["bash", os.path.join(RE, "harness/ctl.sh"), "--slot", slot, "press", action], capture_output=True, text=True)


DEG_PER_S = float(sys.argv[sys.argv.index("--rate") + 1]) if "--rate" in sys.argv else 190.0   # right stick (tester-1: 0.3 s ~ 58 deg at 30 FPS)
diff, last = None, None
for rnd in range(int(sys.argv[sys.argv.index("--rounds") + 1]) if "--rounds" in sys.argv else 3):
    a = pos()
    press("hold:ls_up:0.5")
    b = pos()
    dx, dy = b[0] - a[0], b[1] - a[1]
    if math.hypot(dx, dy) < 0.2:
        print(json.dumps({"round": rnd, "note": "did not move (blocked?)", "position": b}))
        press("hold:ls_down:0.5")
        continue
    heading = math.degrees(math.atan2(dy, dx))
    if last is not None and abs(last[1]) > 0.05:                  # refine the rate from the last turn
        turned = (heading - last[0] + 180) % 360 - 180
        if abs(turned) > 2:
            DEG_PER_S = max(20.0, min(400.0, abs(turned) / last[1]))
    want = math.degrees(math.atan2(ty - b[1], tx - b[0]))
    diff = (want - heading + 180) % 360 - 180          # positive = target to the left (counter-clockwise)
    print(json.dumps({"round": rnd, "heading": round(heading, 1), "want": round(want, 1), "diff": round(diff, 1),
                      "distance": round(math.hypot(tx - b[0], ty - b[1]), 1)}))
    if abs(diff) < 8:
        break
    t = min(2.0, abs(diff) / DEG_PER_S)
    press("hold:%s:%.2f" % ("rs_left" if diff > 0 else "rs_right", t))
    last = (heading, t)
if walk > 0:
    press("hold:ls_up:%.2f" % walk)
    b = pos()
    print(json.dumps({"after_walk": b, "distance": round(math.hypot(tx - b[0], ty - b[1]), 1)}))
