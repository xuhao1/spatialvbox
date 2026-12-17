#!/usr/bin/env python3
"""Writes command files for Android's `uinput` shell tool (`adb shell uinput -`), which lets the
adb shell user create a real virtual input device: the events travel through the kernel, the
InputReader and the window manager exactly like those of a Bluetooth controller or mouse.

    gen-uinput.py gamepad   an Xbox-layout pad (045e:02fd, the axes an Xbox One S pad reports
                            over Bluetooth) that presses every button and moves every axis
    gen-uinput.py mouse     a relative mouse that moves in a known pattern and clicks

The sequences are deterministic, so tools/stage4/input-test.sh can compare what arrives in the
Linux guest with what was injected here (`--expect` prints that list).
"""
import json
import sys

EV_SYN, EV_KEY, EV_REL, EV_ABS = 0, 1, 2, 3
UI_SET_EVBIT, UI_SET_KEYBIT, UI_SET_RELBIT, UI_SET_ABSBIT = 100, 101, 102, 103
# The View button of an Xbox pad over Bluetooth is the Linux key BACK (158), not BTN_SELECT;
# Android delivers it as KEYCODE_BACK and the bridge turns it into the pad's Select.
BTN = {"A": 304, "B": 305, "X": 307, "Y": 308, "TL": 310, "TR": 311, "SELECT": 158, "START": 315, "MODE": 316, "THUMBL": 317, "THUMBR": 318}
ABS_X, ABS_Y, ABS_Z, ABS_RZ, ABS_GAS, ABS_BRAKE, ABS_HAT0X, ABS_HAT0Y = 0, 1, 2, 5, 9, 10, 16, 17
BTN_LEFT, BTN_RIGHT, REL_X, REL_Y, REL_WHEEL = 272, 273, 0, 1, 8

# What the Linux guest must report for the gamepad sequence, in order (evdev names of the
# virtual Xbox 360 pad): buttons one by one, then each axis to an extreme and back.
GAMEPAD_STEPS = (
    [("key", name, BTN[name]) for name in ["A", "B", "X", "Y", "TL", "TR", "SELECT", "START", "MODE", "THUMBL", "THUMBR"]]
    + [("abs", ABS_X, 32767, "ABS_X", 32767), ("abs", ABS_X, -32768, "ABS_X", -32768), ("abs", ABS_X, 0, "ABS_X", 0)]
    + [("abs", ABS_Y, -32768, "ABS_Y", -32768), ("abs", ABS_Y, 0, "ABS_Y", 0)]
    + [("abs", ABS_Z, 32767, "ABS_RX", 32767), ("abs", ABS_Z, 0, "ABS_RX", 0)]
    + [("abs", ABS_RZ, 32767, "ABS_RY", 32767), ("abs", ABS_RZ, 0, "ABS_RY", 0)]
    + [("abs", ABS_BRAKE, 1023, "ABS_Z", 255), ("abs", ABS_BRAKE, 0, "ABS_Z", 0)]
    + [("abs", ABS_GAS, 1023, "ABS_RZ", 255), ("abs", ABS_GAS, 0, "ABS_RZ", 0)]
    + [("abs", ABS_HAT0X, -1, "ABS_HAT0X", -1), ("abs", ABS_HAT0X, 1, "ABS_HAT0X", 1), ("abs", ABS_HAT0X, 0, "ABS_HAT0X", 0)]
    + [("abs", ABS_HAT0Y, 1, "ABS_HAT0Y", 1), ("abs", ABS_HAT0Y, 0, "ABS_HAT0Y", 0)]
)
# Android needs a few seconds to configure a new input device (measured on the headset: events
# injected 4 s after registration were still dropped, 8 s is safe).
SETTLE_MS = 8000
# Relative motion of the mouse sequence: 40 steps of (+5, -3), then a click.
MOUSE_STEPS, MOUSE_DX, MOUSE_DY = 40, 5, -3


def gamepad_expect():
    lines = []
    for step in GAMEPAD_STEPS:
        if step[0] == "key":
            lines += [f"EV_KEY BTN_{step[1]} 1", f"EV_KEY BTN_{step[1]} 0"]
        else:
            lines.append(f"EV_ABS {step[3]} {step[4]}")
    return lines


def emit(commands):
    for command in commands:
        print(json.dumps(command))


def gamepad():
    stick = {"value": 0, "minimum": -32768, "maximum": 32767, "fuzz": 0, "flat": 0, "resolution": 0}
    trigger = {"value": 0, "minimum": 0, "maximum": 1023, "fuzz": 0, "flat": 0, "resolution": 0}
    hat = {"value": 0, "minimum": -1, "maximum": 1, "fuzz": 0, "flat": 0, "resolution": 0}
    commands = [{
        "id": 1, "command": "register", "name": "SpatialVBox Test Pad", "vid": 0x045E, "pid": 0x02FD, "bus": "bluetooth",
        "configuration": [
            {"type": UI_SET_EVBIT, "data": [EV_KEY, EV_ABS]},
            {"type": UI_SET_KEYBIT, "data": sorted(BTN.values())},
            {"type": UI_SET_ABSBIT, "data": [ABS_X, ABS_Y, ABS_Z, ABS_RZ, ABS_GAS, ABS_BRAKE, ABS_HAT0X, ABS_HAT0Y]},
        ],
        "abs_info": [{"code": code, "info": info} for code, info in
                     [(ABS_X, stick), (ABS_Y, stick), (ABS_Z, stick), (ABS_RZ, stick), (ABS_GAS, trigger), (ABS_BRAKE, trigger), (ABS_HAT0X, hat), (ABS_HAT0Y, hat)]],
    }, {"id": 1, "command": "delay", "duration": SETTLE_MS}]
    for step in GAMEPAD_STEPS:
        if step[0] == "key":
            for value in (1, 0):
                commands.append({"id": 1, "command": "inject", "events": [EV_KEY, step[2], value, EV_SYN, 0, 0]})
                commands.append({"id": 1, "command": "delay", "duration": 120})
        else:
            commands.append({"id": 1, "command": "inject", "events": [EV_ABS, step[1], step[2], EV_SYN, 0, 0]})
            commands.append({"id": 1, "command": "delay", "duration": 120})
    commands.append({"id": 1, "command": "delay", "duration": 1500})
    emit(commands)


def mouse():
    commands = [{
        "id": 1, "command": "register", "name": "SpatialVBox Test Mouse", "vid": 0x046D, "pid": 0xC077, "bus": "usb",
        "configuration": [
            {"type": UI_SET_EVBIT, "data": [EV_KEY, EV_REL]},
            {"type": UI_SET_KEYBIT, "data": [BTN_LEFT, BTN_RIGHT]},
            {"type": UI_SET_RELBIT, "data": [REL_X, REL_Y, REL_WHEEL]},
        ],
    }, {"id": 1, "command": "delay", "duration": SETTLE_MS}]
    for _ in range(MOUSE_STEPS):
        commands.append({"id": 1, "command": "inject", "events": [EV_REL, REL_X, MOUSE_DX, EV_REL, REL_Y, MOUSE_DY, EV_SYN, 0, 0]})
        commands.append({"id": 1, "command": "delay", "duration": 25})
    for value in (1, 0):
        commands.append({"id": 1, "command": "inject", "events": [EV_KEY, BTN_LEFT, value, EV_SYN, 0, 0]})
        commands.append({"id": 1, "command": "delay", "duration": 150})
    commands.append({"id": 1, "command": "delay", "duration": 1500})
    emit(commands)


if __name__ == "__main__":
    what = sys.argv[1] if len(sys.argv) > 1 else ""
    if "--expect" in sys.argv:
        print("\n".join(gamepad_expect()))
    elif what == "gamepad":
        gamepad()
    elif what == "mouse":
        mouse()
    else:
        sys.exit(__doc__)
