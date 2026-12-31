"""Build Java with ./java/build.sh and install the Python wheel first."""
import argparse
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import perf_counter_ns

ROOT = Path(__file__).resolve().parents[1]


def setup():
    from resinten_mud import Engine
    e = Engine()
    e.subscribe([])
    for table in ("Watch", "Owner", "Ready", "Enabled", "Hit", "Out"):
        e.create_index(table, [0, 1])
    e.apply(["Hit(t,x) :- Watch(t,x,v), Enabled(t,v)",
             "Out(t,x) :- Hit(t,x), Ready(t,x), Owner(t,x)"])
    return e


def data(count):
    facts = []
    for i in range(16):
        t = f"tenant-{i}"
        facts.extend(("Enabled", t, v) for v in range(256))
        for x in range(count):
            facts.extend([("Owner", t, x), ("Ready", t, x)])
            facts.extend(("Watch", t, x, x % 64 + 64 * j) for j in range(4))
    return facts


def measure(name, operation, expected, recording):
    samples = []
    for i in range(-6, 11):
        start = perf_counter_ns()
        result = operation()
        elapsed = perf_counter_ns() - start
        assert result == expected, name
        del result
        if i >= 0:
            samples.append(elapsed)
    if recording:
        print(f"{name}={median(samples)}")


def python_workload(recording):
    e = setup()
    facts = data(1024)
    assert len(facts) == 102400
    start = perf_counter_ns()
    delta = e.apply_facts(add=facts)
    elapsed = perf_counter_ns() - start
    assert not delta["added"] and e.tables("Out")[0]["count"] == 16384
    print(("ingest=" if recording else "first_ingest=") + str(elapsed))
    owners = [("Owner", f"tenant-{i}", x) for i in range(16) for x in range(64)]
    keys = [(t, k) for _, t, x in owners for k in (x, x + 1024)]
    patterns = [(t, k, None) for t, k in keys]
    hits = [x < 1024 for _, x in keys]
    rows = [[(v,) for v in sorted(range(x, x + 256, 64), key=str)] if x < 1024 else []
            for _, x in keys]
    measure("point", lambda: [e.contains("Out", t, x) for t, x in keys], hits, recording)
    measure("bulk", lambda: e.contains_many("Out", keys), hits, recording)
    measure("project", lambda: e.query_many("Watch", patterns), rows, recording)
    q = e.prepare("Watch(t,x,v), Enabled(t,v)", ["t", "x"])
    measure("prepared", lambda: q.query_many(keys), rows, recording)
    for visible in (False, True):
        if visible:
            e.subscribe(["Out"])
        changes = [{"table": "Out", "row": [t, x]}
                   for _, t, x in sorted(owners, key=lambda r: (r[1], str(r[2])))] if visible else []
        measure("visible" if visible else "hidden",
                lambda: [e.apply_facts(remove=owners), e.apply_facts(add=owners)],
                [{"removed": changes, "added": []}, {"added": changes, "removed": []}], recording)
        assert e.contains("Out", "tenant-0", 0)


def interop(java):
    from resinten_mud import Engine
    with TemporaryDirectory() as tmp:
        before, after = (Path(tmp) / f"{name}.mud" for name in ("before", "after"))
        e = Engine()
        e.execute("Out(t,x) :- Source(t,x)")
        e.apply_facts(add=[("Source", "a\0猫🚪", -(2**63))])
        e.save(before)
        subprocess.run([*java, str(before), str(after)], check=True, cwd=ROOT)
        Engine.verify(after)
        e.load(after)
        assert e.query("Out(t,x)") == [{"t": "java", "x": 2**63 - 1}]
        assert e.apply_facts(remove=[("Source", "java", 2**63 - 1)])["removed"]
        assert not e.exists("Out(_,_)")
    print("Python → Java → Python checkpoint exchange passed", flush=True)


def sample(cmd):
    # Small replies fit in a pipe. wait4 gives this child's own peak on Linux.
    proc = subprocess.Popen(cmd, cwd=ROOT, text=True, stdout=subprocess.PIPE)
    if sys.platform == "linux":
        _, status, usage = os.wait4(proc.pid, 0)
        proc.returncode = os.waitstatus_to_exitcode(status)
        rss = usage.ru_maxrss / 1024
    else:
        proc.wait()
        rss = None
    if proc.returncode:
        raise SystemExit(f"{cmd[0]} exited with status {proc.returncode}")
    with proc.stdout:
        timings = dict(line.strip().split("=") for line in proc.stdout)
    result = {k: int(v) / 1e6 for k, v in timings.items()}
    if rss is not None:
        result["peak_MiB"] = rss
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runs", type=int, default=6)
    parser.add_argument("--interop-only", action="store_true")
    args = parser.parse_args()
    if not __debug__ or args.runs < 1:
        parser.error("use Python without -O and a positive run count")
    subprocess.run(["javac", "--release", "17", "-encoding", "UTF-8", "-cp", "target/mud.jar",
                    "-d", "target/bench", "benchmarks/Benchmark.java"], cwd=ROOT, check=True)
    java = ["java", "-Xms32m", "-Xmx512m", "-XX:ActiveProcessorCount=1", "-XX:+UseSerialGC",
            "-Djava.library.path=target/release", "-cp", os.pathsep.join(["target/mud.jar", "target/bench"]),
            "Benchmark"]
    interop(java)
    if args.interop_only:
        return
    python = [sys.executable, str(Path(__file__).resolve()), "--worker"]
    samples = {"python": [], "java": []}
    for i in range(args.runs):
        for name in list(samples)[::1 if i % 2 == 0 else -1]:
            result = sample(java if name == "java" else python)
            print(json.dumps(dict(run=i, runtime=name, **result)), flush=True)
            samples[name].append(result)
    print("Medians in ms except peak process memory")
    print("operation        Python      Java    Java vs Python")
    for key in samples["python"][0]:
        p, j = (median(x[key] for x in series) for series in samples.values())
        print(f"{key:14} {p:9.3f} {j:9.3f} {j/p-1:+12.1%}")


if __name__ == "__main__":
    if sys.argv[1:] == ["--worker"]:
        python_workload(False)
        python_workload(True)
    else:
        main()
