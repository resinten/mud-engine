"""Correctness model for a two-stage exchange. One process, independent MUD worlds."""
import json
from pathlib import Path
from random import Random
from tempfile import TemporaryDirectory

from resinten_mud import Engine

LOCAL = "Hit(t,k) :- Watch(t,x,k), Ready(t,x)"
FINAL = "Out(t,k) :- Hit(t,k), Allowed(t,k)"
FOLD = "Hit(t,k) :- Contribution(t,k,producer)"
SIGNS = ("added", "removed")
EMPTY = {"added": [], "removed": []}


def world(rules, subscription):
    engine = Engine()
    engine.apply(rules)
    engine.subscribe([subscription])
    return engine


def apply(engine, changes):
    return engine.apply_facts(add=changes["added"], remove=changes["removed"])


def merge(deltas):
    # Comparing lists (not sets) catches accidental duplicate emissions too.
    return {sign: sorted((r for d in deltas for r in d[sign]), key=lambda r: r["row"])
            for sign in SIGNS}


def require(condition, reason):
    if not condition:
        raise AssertionError(reason)


class Pipeline:
    def __init__(self, shards):
        self.local = [world([LOCAL], "Hit") for _ in range(shards)]
        self.final = [world([FOLD, FINAL], "Out") for _ in range(shards)]
        self.epoch = 0
        self.exchanged = 0

    def advance(self, epoch, changes, interrupt=False):
        # Epoch IDs identify immutable input batches in this model.
        if epoch <= self.epoch:
            return EMPTY
        if epoch != self.epoch + 1:
            raise ValueError("missing predecessor")
        n = len(self.local)
        upstream = [{"added": [], "removed": []} for _ in range(n)]
        downstream = [{"added": [], "removed": []} for _ in range(n)]
        for sign in SIGNS:
            for fact in changes[sign]:
                name, tenant, key, *_ = fact
                if name in ("Watch", "Ready"):
                    upstream[key % n][sign].append(fact)
                elif name == "Allowed":
                    downstream[(tenant + key) % n][sign].append(fact)
                else:
                    raise ValueError(name)

        for producer, (engine, batch) in enumerate(zip(self.local, upstream)):
            delta = apply(engine, batch)
            for sign in SIGNS:
                for item in delta[sign]:
                    t, k = item["row"]
                    self.exchanged += 1
                    downstream[(t + k) % n][sign].append(("Contribution", t, k, producer))

        # One commit per destination *after* all producers have finished.
        results = []
        for engine, batch in zip(self.final, downstream):
            results.append(apply(engine, batch))
            if interrupt:
                # The caller must discard the entire tentative generation.
                raise InterruptedError("simulated failure after one destination")
        self.epoch = epoch
        return merge(results)

    def checkpoint(self, directory, partial=False):
        # Model an immutable generation with a single local publication point.
        # No distributed consensus, power-loss durability or sink transaction.
        files = []
        for i, engine in enumerate(self.local + self.final):
            path = directory / f"{self.epoch}-{i}.mud"
            engine.save(path)
            files.append(path.name)
            if partial:
                return
        manifest = {"epoch": self.epoch, "shards": len(self.local), "files": files}
        temp = directory / "next.json"
        temp.write_text(json.dumps(manifest))
        temp.replace(directory / "current.json")

    @classmethod
    def restore(cls, directory):
        manifest = json.loads((directory / "current.json").read_text())
        pipeline = cls(manifest["shards"])
        engines = pipeline.local + pipeline.final
        for engine, name in zip(engines, manifest["files"], strict=True):
            engine.load(directory / name)
        pipeline.epoch = manifest["epoch"]
        return pipeline


def compare(pipeline, epoch, changes, oracle):
    expected = merge([apply(oracle, changes)])
    delta = pipeline.advance(epoch, changes)
    require(delta == expected, (epoch, delta, expected))
    for name, engines in (("Hit", pipeline.local), ("Hit", pipeline.final), ("Out", pipeline.final)):
        def pairs(e):
            return [(r["t"], r["k"]) for r in e.query(f"{name}(t,k)")]

        actual = [pair for e in engines for pair in pairs(e)]
        if engines is pipeline.final:
            require(len(actual) == len(set(actual)), "multiple owners of the same key")
        require(set(actual) == set(pairs(oracle)), (epoch, name))
    return delta


def change(add=(), remove=()):
    return {"added": list(add), "removed": list(remove)}


def recovery(directory):
    pipeline = Pipeline(4)
    oracle = world([LOCAL, FINAL], "Out")
    # Producers 0 and 1 both independently satisfy the same output.
    first = change([("Allowed", 0, 0), ("Watch", 0, 0, 0), ("Watch", 0, 1, 0),
                    ("Ready", 0, 0), ("Ready", 0, 1)])
    compare(pipeline, 1, first, oracle)
    pipeline.checkpoint(directory)
    drop = change(remove=[("Ready", 0, 0)])
    require(compare(pipeline, 2, drop, oracle) == EMPTY, "lost surviving support")
    pipeline.checkpoint(directory, partial=True)
    pipeline = Pipeline.restore(directory)
    require(pipeline.epoch == 1, "selected a partial checkpoint")
    require(pipeline.advance(2, drop) == EMPTY, "wrong replay")
    require(pipeline.advance(2, drop) == EMPTY, "repeated epoch")
    move = change([("Ready", 0, 0)], [("Ready", 0, 1)])
    require(compare(pipeline, 3, move, oracle) == EMPTY, "transient remove/add")
    pipeline.checkpoint(directory)
    try:
        pipeline.advance(4, drop, interrupt=True)
        raise AssertionError("interruption was not exercised")
    except InterruptedError:
        pipeline = Pipeline.restore(directory)
    require(len(compare(pipeline, 4, drop, oracle)["removed"]) == 1, "lost last removal")
    require(pipeline.advance(4, drop) == EMPTY, "duplicate output")
    try:
        pipeline.advance(6, first)
        raise AssertionError("accepted an epoch gap")
    except ValueError:
        pass


def counterexamples():
    # Two partitions reporting the same visible fact are two independent supports.
    naive = world([FINAL], "Out")
    hit = ("Hit", 0, 0)
    naive.apply_facts(add=[("Allowed", 0, 0), hit, hit])
    naive.apply_facts(remove=[hit])
    require(not naive.contains("Out", 0, 0), "expected the naive union to retract too early")

    # A remote echo asserted as a base fact hides a cycle from local DRed.
    oracle = world(["A(x) :- Seed(x)", "B(x) :- A(x)", "A(x) :- B(x)"], "A")
    left = world(["A(x) :- Seed(x)", "A(x) :- RemoteB(x)"], "A")
    right = world(["B(x) :- RemoteA(x)"], "B")
    seed = ("Seed", 1)
    oracle.apply_facts(add=[seed])
    left.apply_facts(add=[seed])
    require(left.contains("A", 1), "missing seed")
    right.apply_facts(add=[("RemoteA", 1)])
    require(right.contains("B", 1), "missing remote step")
    left.apply_facts(add=[("RemoteB", 1)])
    oracle.apply_facts(remove=[seed])
    delta = left.apply_facts(remove=[seed])
    require(delta == EMPTY and left.contains("A", 1) and not oracle.contains("A", 1),
            "expected the naive split cycle to retain a stale row")
    print("Reproduced premature deletion and self-sustaining remote cycle")


def randomized(shards):
    rng = Random(41)
    pipeline = Pipeline(shards)
    oracle = world([LOCAL, FINAL], "Out")
    pool = ([("Watch", t, x, k) for t in range(3) for x in range(16) for k in range(8)]
            + [("Ready", t, x) for t in range(3) for x in range(16)]
            + [("Allowed", t, k) for t in range(3) for k in range(8)])
    emitted = 0
    for epoch in range(1, 101):
        changes = change(rng.choices(pool, k=30), rng.choices(pool, k=30))
        delta = compare(pipeline, epoch, changes, oracle)
        emitted += sum(map(len, delta.values()))
    print(f"width={shards}, 100 epochs, {pipeline.exchanged} contributions, "
          f"{emitted} final changes")


if __name__ == "__main__":
    counterexamples()
    with TemporaryDirectory() as root:
        recovery(Path(root))
    for width in (1, 2, 4, 8):
        randomized(width)
    print("Exact reference comparisons and recovery checks passed")
