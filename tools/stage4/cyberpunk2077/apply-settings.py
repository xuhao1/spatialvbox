#!/usr/bin/env python3
"""Applies the SpatialVBox Cyberpunk 2077 profile (settings-720p-low.json) to the game's own
UserSettings.json, option by option, and says exactly what it did.

    apply-settings.py <UserSettings.json> [--profile settings-720p-low.json] [--dry-run]
    apply-settings.py <UserSettings.json> --from-template     the game has never been started
    apply-settings.py --find [prefix-dir]                      where the file is in a Wine prefix

The game's file lists every option with its allowed values ("values") or range. A wanted value
is only written when the game offers it; a wanted LIST means "the first of these the game
offers" (FSR 3 if this build has it, else FSR 2.1). Options the file does not have are reported,
never invented. The original is kept beside it as UserSettings.json.svbox-backup (first run only).
"""
import json
import os
import shutil
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
RELATIVE = "drive_c/users/steamuser/AppData/Local/CD Projekt Red/Cyberpunk 2077/UserSettings.json"


def choose(option, wanted):
    """The value to write for `option`, or (None, reason)."""
    candidates = wanted if isinstance(wanted, list) else [wanted]
    allowed = option.get("values")
    for candidate in candidates:
        if isinstance(allowed, list) and allowed:
            for value in allowed:
                if value == candidate or (isinstance(value, str) and isinstance(candidate, str) and value.lower() == candidate.lower()):
                    return value, None
            continue
        current = option.get("value")
        # No list of values: the type of the current value decides what fits.
        if isinstance(current, bool) != isinstance(candidate, bool) and current is not None:
            continue
        if isinstance(candidate, (int, float)) and not isinstance(candidate, bool):
            low, high = option.get("min_value"), option.get("max_value")
            if low is not None and candidate < low:
                return low, None
            if high is not None and candidate > high:
                return high, None
        return candidate, None
    return None, f"the game offers {allowed!r}, the profile wants one of {candidates!r}"


def apply(settings, profile):
    seen, changed, kept, refused = set(), [], [], []
    for group in settings.get("data", []):
        for option in group.get("options", []):
            name = option.get("name")
            if name not in profile:
                continue
            seen.add(name)
            value, reason = choose(option, profile[name])
            where = f"{group.get('group_name')}/{name}"
            if reason:
                refused.append(f"{where}: {reason}")
            elif option.get("value") == value:
                kept.append(f"{where} = {value!r}")
            else:
                changed.append(f"{where}: {option.get('value')!r} -> {value!r}")
                option["value"] = value
                # "index" mirrors the position of the value in "values" where the game stores it.
                if isinstance(option.get("values"), list) and "index" in option and value in option["values"]:
                    option["index"] = option["values"].index(value)
    missing = sorted(name for name in profile if name not in seen)
    return changed, kept, refused, missing


def find(prefix):
    roots = [prefix] if prefix else ["/workspace/steamapps/compatdata/1091500/pfx", "/workspace/steamapps/compatdata"]
    for root in roots:
        for directory, _, files in os.walk(root):
            if "UserSettings.json" in files and "Cyberpunk 2077" in directory:
                print(os.path.join(directory, "UserSettings.json"))
                return 0
    print(f"no UserSettings.json under {roots}: start the game once (it writes the file), or use --from-template. Expected at <prefix>/{RELATIVE}", file=sys.stderr)
    return 1


def main(argv):
    if "--find" in argv:
        rest = [a for a in argv if a != "--find"]
        return find(rest[0] if rest else None)
    if not argv or argv[0].startswith("--"):
        print(__doc__)
        return 2
    path = argv[0]
    profile_path = argv[argv.index("--profile") + 1] if "--profile" in argv else os.path.join(HERE, "settings-720p-low.json")
    with open(profile_path, encoding="utf-8") as handle:
        profile = {key: value for key, value in json.load(handle).items() if not key.startswith("_")}
    if "--from-template" in argv:
        if os.path.exists(path):
            print(f"{path} exists: apply the profile to it instead (no --from-template)", file=sys.stderr)
            return 1
        with open(os.path.join(HERE, "UserSettings.template.json"), encoding="utf-8") as handle:
            settings = json.load(handle)
        settings.pop("_comment", None)
    else:
        with open(path, encoding="utf-8") as handle:
            settings = json.load(handle)
    changed, kept, refused, missing = apply(settings, profile)
    for line in changed:
        print(f"set      {line}")
    for line in kept:
        print(f"already  {line}")
    for line in refused:
        print(f"REFUSED  {line}")
    for name in missing:
        print(f"MISSING  no option named {name!r} in this file (other game version?): set it in the game's menu")
    print(f"summary: {len(changed)} changed, {len(kept)} already right, {len(refused)} refused, {len(missing)} not in the file")
    if "--dry-run" in argv:
        return 0
    if os.path.exists(path) and not os.path.exists(path + ".svbox-backup"):
        shutil.copy2(path, path + ".svbox-backup")
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    with open(path, "w", encoding="utf-8") as handle:
        json.dump(settings, handle, indent=4)
        handle.write("\n")
    print(f"written: {path}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
