"""Linux capacity experiment. Each shard and each restore gets a fresh process."""
import argparse
import itertools
import json
from pathlib import Path
import resource
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from tempfile import TemporaryDirectory
from time import perf_counter

from resinten_mud import Engine

MIB = 1024 * 1024
TENANTS = 64
TAGS = 128
BATCH = 2048
RULES = [
    "Eligible(t,x) :- Watch(t,x,k), Enabled(t,k)",
    "Out(t,x) :- Eligible(t,x), Ready(t,x), Owner(t,x)",
]


def batches(items):
    it = iter(items)
    while rows := list(itertools.islice(it, BATCH)):
        yield rows


def entities(count, skew, partition, workers, shard):
    # Synthetic source generated locally. No coordinator holds the data set.
    for x in range(count):
        tenant = x % TENANTS
        if skew:
            tenant = 0 if x % 4 != 3 else 1 + (x // 4) % (TENANTS - 1)
        slot = tenant if partition == "tenant" else (x // TENANTS) % 1024
        if slot % workers == shard:
            yield tenant, x


def facts(keys):
    for t, x in keys:
        yield "Owner", t, x
        yield "Ready", t, x
        yield "Watch", t, x, x % (TAGS // 2)
        yield "Watch", t, x, x % (TAGS // 2) + TAGS // 2


def memory():
    fields = Path("/proc/self/status").read_text().splitlines()
    return {line.split(":")[0]: round(int(line.split()[1]) / 1024, 2)
            for line in fields if line.startswith(("VmPeak:", "VmRSS:", "VmHWM:"))}


def check(world, source, removed=False):
    # Checking every expected member plus cardinality also excludes unexpected rows.
    count = 0
    for keys in batches(source()):
        expected = [not removed or x % 17 != 0 for _, x in keys]
        if world.contains_many("Out", keys) != expected:
            raise AssertionError("membership mismatch")
        count += sum(expected)
    if world.tables("Out")[0]["count"] != count:
        raise AssertionError("unexpected output rows")
    return count


def worker(phase, directory, count, workers, shard, partition, skew, limit_mib):
    if limit_mib:
        _, hard = resource.getrlimit(resource.RLIMIT_AS)
        resource.setrlimit(resource.RLIMIT_AS, (limit_mib * MIB, hard))

    def source():
        return entities(count, skew, partition, workers, shard)

    file = Path(directory) / f"{shard}.mud"
    world = Engine(threads=1)
    for name in ("Watch", "Enabled", "Ready", "Owner", "Eligible", "Out"):
        world.create_index(name, [0, 1])
    world.subscribe([])
    start = perf_counter()
    if phase == "build":
        world.apply(RULES)
        # Split entities within tenants only by replicating the small dimension.
        tenants = [t for t in range(TENANTS) if partition == "entity" or t % workers == shard]
        world.apply_facts(add=(("Enabled", t, k) for t in tenants for k in range(TAGS)))
        for keys in batches(source()):
            world.apply_facts(add=facts(keys))
        result = {"build_s": perf_counter() - start, "dimension": len(tenants) * TAGS}
        result["resident_mib"] = memory()["VmRSS"]
        result["rows"] = check(world, source)
        start = perf_counter()
        world.save(file)
        result.update(save_s=perf_counter() - start, file_bytes=file.stat().st_size)
    else:
        world.load(file)
        result = {"load_s": perf_counter() - start}
        check(world, source)
        world.subscribe(["Out"])
        removed = 0
        for keys in batches((t, x) for t, x in source() if x % 17 == 0):
            changes = [("Owner", t, x) for t, x in keys]
            delta = world.apply_facts(remove=changes)
            lost = [(f["table"], *f["row"]) for f in delta["removed"]]
            if delta["added"] or sorted(lost) != [("Out", t, x) for t, x in sorted(keys)]:
                raise AssertionError("wrong removal delta after restore")
            if world.apply_facts(remove=changes) != {"added": [], "removed": []}:
                raise AssertionError("duplicate removal emitted an extra change")
            removed += len(keys)
        result.update(removed=removed, remaining=check(world, source, removed=True))
    result.update(memory())
    return result


def run(args):
    # A subprocess failure (including a memory limit) must fail the whole run.
    with TemporaryDirectory() as directory, ThreadPoolExecutor(args.workers) as pool:
        def launch(phase, shard):
            request = [phase, directory, args.entities, args.workers, shard,
                       args.partition, args.skew, args.limit_mib]
            return json.loads(subprocess.check_output(
                [sys.executable, __file__, "--child", json.dumps(request)], text=True))

        def phase(name):
            return list(pool.map(lambda shard: launch(name, shard), range(args.workers)))

        build = phase("build")
        restore = phase("restore")
    if sum(r["rows"] for r in build) != args.entities:
        raise AssertionError("partition did not cover input")
    removed = (args.entities + 16) // 17
    if (sum(r["removed"] for r in restore) != removed or
            sum(r["remaining"] for r in restore) != args.entities - removed):
        raise AssertionError("recovery totals differ")
    return {
        **vars(args),
        "logical_facts": 4 * args.entities + TENANTS * TAGS,
        "physical_facts": 4 * args.entities + sum(r["dimension"] for r in build),
        "max_resident_mib": max(r["resident_mib"] for r in build),
        "sum_resident_mib": round(sum(r["resident_mib"] for r in build), 2),
        "max_peak_rss_mib": max(r["VmHWM"] for r in build + restore),
        "max_address_mib": max(r["VmPeak"] for r in build + restore),
        "checkpoint_mib": round(sum(r["file_bytes"] for r in build) / MIB, 2),
        "build": build, "restore": restore,
    }


if __name__ == "__main__":
    if sys.argv[1:2] == ["--child"]:
        print(json.dumps(worker(*json.loads(sys.argv[2]))))
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("--entities", type=int, default=262144)
        parser.add_argument("--workers", type=int, choices=[1, 2, 4, 8], default=4)
        parser.add_argument("--partition", choices=["tenant", "entity"], default="tenant")
        parser.add_argument("--skew", action="store_true")
        parser.add_argument("--limit-mib", type=int, default=0, help="worker address-space limit")
        options = parser.parse_args()
        if options.entities <= 0 or options.limit_mib < 0:
            parser.error("expected positive entity count and nonnegative limit")
        print(json.dumps(run(options)))
