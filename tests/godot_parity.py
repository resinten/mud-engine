"""Compare the installed Python wheel to the staged Godot extension."""
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from resinten_mud import Engine, EngineError, PreparedQuery

NAME = 'Zoë "猫" 🚪'
MINIMUM, MAXIMUM = -(2**63), 2**63 - 1


def scenario(before, local):
    source = Engine()
    source.apply(["CanUse(p,i) :- Has(p,k), Opens(k,i)"])
    source.apply_facts(add=[("Has", NAME, 7), ("Opens", 7, "gate"), ("Special", "a\0b")])
    source.save(before)
    e = Engine(threads=2)
    e.apply(["CanUse(p,i) :- Has(p,k), Opens(k,i)"])
    e.create_index("Has", [0, 1])
    plan = e.prepare("Has(p,k), Opens(k,i)", ["p"])
    out = dict(parameters=plan.parameters, columns=plan.columns)
    e.subscribe(["CanUse"])
    facts = [("Has", NAME, MINIMUM), ("Has", NAME, MINIMUM),
             ("Opens", MINIMUM, MAXIMUM), ("Opens", MINIMUM, "door")]
    out["add"] = e.apply_facts(add=facts)
    out["duplicate"] = e.apply_facts(add=facts)
    out["lookup"] = e.contains("CanUse", NAME, MAXIMUM)
    out["hits"] = e.contains_many("CanUse", [(NAME, MAXIMUM), (NAME, "missing"), (NAME, MAXIMUM)])
    out["groups"] = e.query_many("CanUse", [(NAME, None), ("absent", None),
                                             (None, None), (NAME, MAXIMUM), (NAME, None)])
    out["query"] = e.query("?CanUse(p,i)")
    out["bound"] = e.exists("CanUse(_,_)")
    out["single"] = plan.query(NAME)
    e.create_index("Opens", [0])
    out["prepared"] = plan.query_many([(NAME,), ("missing",), (NAME,)])
    out["rules"] = e.rules("Can")
    out["tables"] = e.tables("Can")
    try:
        e.apply_facts(add=[("Bad", 1), ("Has", NAME)])
    except EngineError:
        assert not e.contains("Bad", 1)
    else:
        raise AssertionError("accepted wrong arity")
    e.save(local)
    e.subscribe_all()
    out["remove"] = e.apply_facts(remove=[("Has", NAME, MINIMUM)])
    e.load(local)
    out["restored"] = plan.query(NAME)
    e.load(before)
    out["external"] = plan.query(NAME)
    out["compact"] = e.compact()
    out["final"] = e.apply_facts(add=[("Has", "keeper", 7)])
    out["catalog"] = e.tables()
    return e, json.loads(json.dumps(out))


def main(godot):
    with TemporaryDirectory() as directory:
        before, local, after = [Path(directory) / (name + " 猫.mud")
                                for name in ("python", "local", "godot")]
        expected, report = scenario(before, local)
        result = subprocess.run([godot, "--headless", "--path", "godot", "--script", "parity.gd",
                                 "--", str(before), str(after)], timeout=35, check=True,
                                stdout=subprocess.PIPE, text=True)
        actual = json.loads(next(line[7:] for line in result.stdout.splitlines()
                                 if line.startswith("PARITY ")))
        # Flag new Python entry points until their GDScript equivalents are considered.
        for cls, methods in zip((Engine, PreparedQuery), actual.pop("api"), strict=True):
            missing = {name for name in dir(cls) if not name.startswith("_")} - set(methods)
            assert not missing, (cls, missing)
        for key in report.keys() | actual.keys():
            assert report[key] == actual[key], (key, report[key], actual[key])
        Engine.verify(after)
        restored = Engine()
        restored.load(after)
        assert restored.rules() == expected.rules()
        assert restored.tables() == expected.tables()
        for table in expected.tables():
            pattern = (None,) * table["arity"]
            name = table["name"]
            assert restored.query_many(name, [pattern]) == expected.query_many(name, [pattern])
        print("Godot ↔ Python parity passed")


if __name__ == "__main__":
    main(sys.argv[1])
