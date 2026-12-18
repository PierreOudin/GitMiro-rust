"""GM-105: one table of what each probe did to refs/remotes/<name>/HEAD, per Git version.
Usage (from docs/gm105/results): python -I ../summarize.py > summary.md"""
import re

VERSIONS = ["2.39.5", "2.48.2", "2.49.0", "2.49.1", "2.50.2"]
data, labels = {}, []
for version in VERSIONS:
    current = None
    for line in open(f"probe-{version}.txt", encoding="utf-8"):
        match = re.match(r"^(\S.*?) \| exit=(\d+)", line)
        if match:
            current = match.group(1)
            data[(version, current)] = {"exit": match.group(2), "old": None, "new": None, "hint": False}
            if current not in labels:
                labels.append(current)
        elif current and re.match(r"^    [<>] refs/remotes/\S+/HEAD ", line):
            side, _, _, target = (line.split() + [""])[:4]
            data[(version, current)]["old" if side == "<" else "new"] = target
        elif current and "hint: Run 'git remote set-head" in line:
            data[(version, current)]["hint"] = True


def cell(version, label):
    entry = data[(version, label)]
    old, new = entry["old"], entry["new"]
    if old is None and new is None:
        text = "-"
    elif old is None:
        text = f"created -> {new.rsplit('/', 1)[-1]}"
    elif new is None:
        text = "deleted"
    elif old == new:
        text = "-"  # same symref target; only the id it resolves to moved
    else:
        text = f"moved {old.rsplit('/', 1)[-1]} -> {new.rsplit('/', 1)[-1]}"
    if entry["hint"]:
        text += " (hint)"
    return text if entry["exit"] == "0" else f"{text}, exit {entry['exit']}"


print("| probe | " + " | ".join(VERSIONS) + " |")
print("|---|" + "---|" * len(VERSIONS))
for label in labels:
    print(f"| {label} | " + " | ".join(cell(version, label) for version in VERSIONS) + " |")
