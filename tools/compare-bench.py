"""Compares two builds with the GUI bench on one machine:

    python tools/compare-bench.py OLD_EXE NEW_EXE ROUNDS OUT_FOLDER

Both must have the same bench (see part.yml, [speed]). Each round runs every
probe with both builds, the second round in the opposite order. For each
number: the median and the range of the rounds, and the median of the ratios
new / old of the same round. More than 5 % slower is marked "SLOWER".
"""
import json, os, statistics, subprocess, sys

old, new, rounds, out = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2]), int(sys.argv[3]), os.path.abspath(sys.argv[4])
os.makedirs(out, exist_ok=True)
GROUPS = [
    [("old", "standard"), ("new", "standard")],
    [("old", "synthetic"), ("new", "synthetic")],
    [("old", "folders"), ("new", "folders"), ("new", "examples")],
]
runs = {}


def run(build, probe, number):
    path = os.path.join(out, f"{probe}-{build}-{number}.json")
    words = [old if build == "old" else new, "bench", "--client", "gui", "--seconds", "5", "--json", path]
    if probe != "standard":
        words += ["--perf-canvas", probe]
    env = dict(os.environ)
    if number == 0:
        env["CANVAS_GUI_SCREENS"] = os.path.join(out, f"{probe}-{build}")
        os.makedirs(env["CANVAS_GUI_SCREENS"], exist_ok=True)
    for attempt in range(2):
        done = subprocess.run(words, env=env, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=600)
        if done.returncode == 0:
            with open(path, encoding="utf-8") as file:
                return json.load(file)
        print(f"{build} {probe} round {number} failed (try {attempt + 1}):\n{done.stderr[-3000:]}", flush=True)
    return None


def numbers(value, name=""):
    """Every number of a report that is a cost (lower is better)."""
    if isinstance(value, dict):
        for key, inner in value.items():
            if key not in ("p99", "max", "n", "frames", "seconds", "scale", "boxes_drawn", "boxes_in_model", "cards", "factory_frames", "sessions", "boxes", "groups", "dpi_scale"):
                yield from numbers(inner, f"{name}.{key}" if name else key)
    elif isinstance(value, (int, float)) and not isinstance(value, bool):
        yield name, float(value)


for number in range(rounds):
    for group in GROUPS:
        for build, probe in group if number % 2 == 0 else reversed(group):
            report = run(build, probe, number)
            if report:
                runs.setdefault((build, probe), {})[number] = report
    print(f"round {number + 1} of {rounds} done", flush=True)

lines, summary = [], []
for (a, b) in [(("old", "standard"), ("new", "standard")), (("old", "synthetic"), ("new", "synthetic")), (("old", "folders"), ("new", "folders")), (("old", "folders"), ("new", "examples")), (("new", "folders"), ("new", "examples"))]:
    before, after = runs.get(a, {}), runs.get(b, {})
    both = sorted(set(before) & set(after))
    lines += ["", f"### {a[0]} {a[1]} -> {b[0]} {b[1]} ({len(both)} rounds)", "", "| number | before: median (range) | after: median (range) | after / before | |", "|---|---|---|---|---|"]
    if not both:
        continue
    left, right = ({n: dict(numbers(side[n])) for n in both} for side in (before, after))
    for name in left[both[0]]:
        pairs = [(left[n][name], right[n][name]) for n in both if name in left[n] and name in right[n]]
        if not pairs:
            continue
        xs, ys = zip(*pairs)
        mx, my = statistics.median(xs), statistics.median(ys)
        ratios = [y / x for x, y in pairs if x > 0]
        ratio = statistics.median(ratios) if ratios else 1.0
        over = "SLOWER" if ratio > 1.05 and my > mx * 1.05 else ""
        lines.append(f"| {name} | {mx:.2f} ({min(xs):.2f}-{max(xs):.2f}) | {my:.2f} ({min(ys):.2f}-{max(ys):.2f}) | {ratio:.3f} | {over} |")
        if over:
            summary.append(f"{b[1]} vs {a[0]} {a[1]}: {name} {mx:.2f} -> {my:.2f} ({ratio:.3f})")
text = "\n".join(lines + ["", f"{len(summary)} numbers more than 5 % over:"] + summary) + "\n"
sys.stdout.reconfigure(encoding="utf-8")
print(text)
with open(os.path.join(out, "compare.md"), "w", encoding="utf-8") as file:
    file.write(text)
if os.environ.get("GITHUB_STEP_SUMMARY"):
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as file:
        file.write(text)
if any(len(runs.get(key, {})) < min(rounds, 5) for group in GROUPS for key in group):
    sys.exit("fewer than five rounds of a probe")
