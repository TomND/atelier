"""Compares two builds with the GUI bench on one machine:

    python tools/compare-bench.py OLD_EXE NEW_EXE ROUNDS OUT_FOLDER
    python tools/compare-bench.py --read OUT_FOLDER

Both must have the same bench (see `speed` in long.yml). Each round runs every
probe with both builds, the second round in the opposite order; the start
alone gets STARTS rounds, because it varies most. For each number: the median
and the range of the rounds, and the median of the ratios new / old of the
same round. `--read` judges the reports that are there already.

A number of LIMITED that is more than 5 % over makes the run fail, except one
of ACCEPTED under its ceiling. The other numbers are parts of these, or vary
too much from run to run: they are listed, and do not fail the run.
"""
import json, os, re, statistics, subprocess, sys

LIMIT = 1.05
STARTS = 21
GROUPS = [
    [("old", "standard"), ("new", "standard")],
    [("old", "synthetic"), ("new", "synthetic")],
    [("old", "folders"), ("new", "folders"), ("new", "examples")],
]
START = [("old", "start"), ("new", "start")]
PAIRS = [(("old", "standard"), ("new", "standard")), (START[0], START[1]), (("old", "synthetic"), ("new", "synthetic")), (("old", "folders"), ("new", "folders")), (("old", "folders"), ("new", "examples")), (("new", "folders"), ("new", "examples"))]
# What a person waits for or sees, and the memory at rest.
LIMITED = re.compile(r"first_paint\..*|at_rest\..*_mb|(panning_100pct|panning\.zoom_\d+|streaming_4_tiles_100pct)\.frame_ms\.p50|full_frame_1300_boxes_fit\.full_frame_ms\.p50")
# The sum of two pairs that are judged: only listed.
LISTED = (("old", "folders"), ("new", "examples"))
# What was seen and accepted: system, the build of "before", probe, number, the
# ratio it may reach, or else how much more (ms, MB), and why. With "before" of
# the new build it is what three working factories cost over the same boxes.
ACCEPTED = [
    ("Windows", "old", "start", r"first_paint\.first_start_of_a_build_ms", 1.60, 0, "one time for each update: it copies the stores for the way back (seen 1.51)"),
    ("Linux", "old", "start", r"first_paint\.first_start_of_a_build_ms", 1.25, 0, "one time for each update: it copies the stores for the way back (seen 1.16)"),
    ("Windows", "old", "standard", r"first_paint\.warm_.*", 1.15, 0, "a known difference (seen 1.10, 13 to 23 ms)"),
    ("Windows", "old", "synthetic|folders", r"at_rest\.service_mb", 1.17, 0, "a known difference (seen 1.13, 0.7 MB)"),
    ("Windows", "new", "examples", r"at_rest\.service_mb", 0, 2.0, "three working factories (seen 1.8 MB)"),
    ("Linux", "new", "examples", r"at_rest\.service_mb", 0, 1.5, "three working factories (seen 1.1 MB)"),
    ("Linux", "new", "examples", r"panning\.zoom_50\.frame_ms\.p50", 1.10, 0.3, "the words of three factories in their frames"),
    # A real cost: p95 at 50 % is 3.61 ms of the 16.7 ms of a frame at 60 Hz.
    ("Windows", "new", "examples", r"panning\.zoom_50\.frame_ms\.p50", 1.20, 0.35, "three factories draw more than the plain boxes (seen 2.31 -> 2.63 ms)"),
    ("Windows", "new", "examples", r"panning\.zoom_25\.frame_ms\.p50", 1.10, 0.2, "three factories draw more than the plain boxes (seen 2.04 -> 2.17 ms)"),
]


def accepted(system, a, b, name):
    return next((one for one in ACCEPTED if re.fullmatch(one[0], system) and one[1] == a[0] and re.fullmatch(one[2], b[1]) and re.fullmatch(one[3], name)), None)


def ceiling(one):
    return " or ".join(([f"{one[4]:.2f} times"] if one[4] else []) + ([f"{one[5]:.2f} more"] if one[5] else []))


def run(exes, out, build, probe, number):
    path = os.path.join(out, f"{probe}-{build}-{number}.json")
    words = [exes[build], "bench", "--client", "gui", "--seconds", "5", "--json", path]
    if probe != "standard":
        words += ["--perf-canvas", probe]
    env = dict(os.environ)
    if number == 0:
        env["CANVAS_GUI_SCREENS"] = os.path.join(out, f"{probe}-{build}")
        os.makedirs(env["CANVAS_GUI_SCREENS"], exist_ok=True)
    for attempt in range(2):
        done = subprocess.run(words, env=env, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=600)
        if done.returncode == 0:
            return
        print(f"{build} {probe} round {number} failed (try {attempt + 1}):\n{done.stderr[-3000:]}", flush=True)
    if os.path.exists(path):
        os.remove(path)


def measure(old, new, rounds, out):
    os.makedirs(out, exist_ok=True)
    exes = {"old": os.path.abspath(old), "new": os.path.abspath(new)}
    for number in range(STARTS):
        for build, probe in START if number % 2 == 0 else reversed(START):
            run(exes, out, build, probe, number)
    print(f"{STARTS} rounds of the start done", flush=True)
    for number in range(rounds):
        for group in GROUPS:
            for build, probe in group if number % 2 == 0 else reversed(group):
                run(exes, out, build, probe, number)
        print(f"round {number + 1} of {rounds} done", flush=True)


def reports(out):
    """(build, probe) -> round -> report."""
    runs = {}
    for name in os.listdir(out):
        found = re.fullmatch(r"(\w+)-(old|new)-(\d+)\.json", name)
        if found:
            with open(os.path.join(out, name), encoding="utf-8") as file:
                runs.setdefault((found[2], found[1]), {})[int(found[3])] = json.load(file)
    return runs


def numbers(value, name=""):
    """Every number of a report that is a cost (lower is better)."""
    if isinstance(value, dict):
        for key, inner in value.items():
            if key not in ("p99", "max", "n", "frames", "seconds", "scale", "boxes_drawn", "boxes_in_model", "cards", "factory_frames", "sessions", "boxes", "groups", "dpi_scale"):
                yield from numbers(inner, f"{name}.{key}" if name else key)
    elif isinstance(value, (int, float)) and not isinstance(value, bool):
        yield name, float(value)


def judge(runs, system):
    """The report as Markdown, and what fails the run."""
    lines, over, other, bad = [], [], [], []
    for a, b in PAIRS:
        before, after = runs.get(a, {}), runs.get(b, {})
        both = sorted(set(before) & set(after))
        what = f"{a[0]} {a[1]} -> {b[0]} {b[1]}"
        lines += ["", f"### {what} ({len(both)} rounds)", "", "| number | before: median (range) | after: median (range) | after / before | |", "|---|---|---|---|---|"]
        if len(both) < 5:
            bad.append(f"{what}: only {len(both)} rounds")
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
            slower = ratio > LIMIT and my > mx * LIMIT
            lines.append(f"| {name} | {mx:.2f} ({min(xs):.2f}-{max(xs):.2f}) | {my:.2f} ({min(ys):.2f}-{max(ys):.2f}) | {ratio:.3f} | {'SLOWER' if slower else ''} |")
            if not slower:
                continue
            row = f"| {what} | {name} | {mx:.2f} | {my:.2f} | {ratio:.3f} |"
            known = accepted(system, a, b, name)
            # Its few cold starts say less than the many of the start alone.
            if (a, b) == LISTED or not LIMITED.fullmatch(name) or (a[1] == "standard" and re.match(r"first_paint\.(cold|first)", name)):
                other.append(row)
            elif known and (ratio <= known[4] or my - mx <= known[5]):
                over.append(f"{row} accepted up to {ceiling(known)}: {known[6]} |")
            else:
                over.append(f"{row} {f'OVER ITS CEILING {ceiling(known)}' if known else 'OVER'} |")
                bad.append(f"{what}: {name} {mx:.2f} -> {my:.2f} ({ratio:.3f})")
    lines += ["", f"## Parts and unsteady numbers more than 5 % over, without a limit of their own: {len(other)}", "", "| probes | number | before | after | after / before |", "|---|---|---|---|---|"] + other
    lines += ["", f"## Over the limit: {len(over)}, not accepted: {len(bad)}", "", "| probes | number | before | after | after / before | |", "|---|---|---|---|---|---|"] + over
    return "\n".join(lines) + "\n", bad


def main():
    if sys.argv[1] == "--read":
        out = os.path.abspath(sys.argv[2])
    else:
        out = os.path.abspath(sys.argv[4])
        measure(sys.argv[1], sys.argv[2], int(sys.argv[3]), out)
    text, bad = judge(reports(out), {"win32": "Windows", "linux": "Linux", "darwin": "macOS"}.get(os.environ.get("BENCH_SYSTEM", sys.platform), sys.platform))
    sys.stdout.reconfigure(encoding="utf-8")
    print(text)
    with open(os.path.join(out, "compare.md"), "w", encoding="utf-8") as file:
        file.write(text)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as file:
            file.write(text)
    if bad:
        sys.exit("not in the limits:\n" + "\n".join(bad))


if __name__ == "__main__":
    main()
