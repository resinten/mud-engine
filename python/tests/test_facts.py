import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from resinten_mud import Engine, EngineError


EMPTY = {"added": [], "removed": []}


class TestFacts(unittest.TestCase):
    def setUp(self):
        self.e = Engine()

    def test_text_and_tuples_share_identity(self):
        e = self.e
        fields = ('雪\n"), Evil("a', "_", "1", 1, -(2**63), 2**63 - 1)
        fact = ("Data", *fields)
        text = "Data(" + ",".join(map(json.dumps, fields)) + ")"
        delta = e.apply_facts(add=[fact, fact], remove=[fact])
        self.assertEqual(delta, {"added": [{"table": "Data", "row": list(fields)}], "removed": []})
        self.assertTrue(e.contains(*fact))
        self.assertTrue(e.exists("?" + text + "."))
        self.assertEqual(e.apply([text]), EMPTY)
        self.assertEqual(e.apply_facts([fact], [fact]), EMPTY)
        self.assertEqual(e.execute("-" + text)["removed"], delta["added"])
        self.assertFalse(e.contains(*fact))
        self.assertEqual(e.apply_facts(), EMPTY)
        e.apply_facts((("V", x) for x in (1, "1")))
        e.apply_facts(remove=[("V", 1)])
        self.assertTrue(e.contains("V", "1"))
        self.assertFalse(e.contains("V", 1))
        self.assertFalse(e.contains("Unknown", 1))
        self.assertEqual(e.tables("Unknown"), [])
        e.apply_facts([("Flag",)])
        self.assertTrue(e.contains("Flag"))
        self.assertTrue(e.exists("Flag()"))

    def test_last_command_wins_before_consolidation(self):
        # The unrelated swap forces a mixed commit even if the repeated
        # assertion ends up unchanged. A later deletion detects stale counts.
        for initial in (False, True):
            for final in (False, True):
                with self.subTest(initial=initial, final=final):
                    e = Engine()
                    e.apply(["Out(x) :- A(x)", "Old(0)"] + (["A(1)"] if initial else []))
                    e.subscribe(["Out"])
                    out = [{"table": "Out", "row": [1]}]
                    commands = ["-A(1)", "+A(1)"] if final else ["+A(1)", "-A(1)"]
                    delta = e.apply([commands[0], "-Old(0)", "New(0)", commands[1]])
                    self.assertEqual(delta, {
                        "added": out if final and not initial else [],
                        "removed": out if initial and not final else [],
                    })
                    self.assertEqual(e.contains("A", 1), final)
                    self.assertEqual(e.contains("Out", 1), final)
                    self.assertEqual(e.execute("-A(1)")["removed"], out if final else [])

    def test_assertion_order_with_an_independent_rule_proof(self):
        e = self.e
        e.apply(["Grant(1)", "Access(x) :- Grant(x)", "Out(x) :- Access(x)"])
        e.subscribe(["Out"])
        out = [{"table": "Out", "row": [1]}]
        # A tuple in both lists is asserted, even as its rule proof disappears.
        access = ("Access", 1)
        self.assertEqual(e.apply_facts(add=[access], remove=[access, ("Grant", 1)]), EMPTY)
        self.assertTrue(e.contains("Out", 1))
        # The last textual operation removes only the assertion. Grant still
        # supplies one proof, which must disappear exactly once on deletion.
        self.assertEqual(e.apply(["+Access(1)", "Grant(1)", "-Access(1)"]), EMPTY)
        self.assertTrue(e.contains("Out", 1))
        self.assertEqual(e.execute("-Grant(1)"), {"added": [], "removed": out})
        self.assertFalse(e.contains("Access", 1))

    def test_invalid_input_is_atomic(self):
        e = self.e
        e.execute("Keep(1)")
        for row in [(), ("bad-name", 1), (1,), ("Keep",), ("A", 1, 2),
                    ("A", True), ("A", 2**63), ("A", None), ("A", 1.0), 'A(7)']:
            with self.subTest(row=row), self.assertRaises((EngineError, TypeError, OverflowError)):
                e.apply_facts(add=[("A", 1), row], remove=[("Keep", 1)])
            self.assertTrue(e.contains("Keep", 1))
            self.assertEqual(e.tables("A"), [])
        with self.assertRaises(EngineError):
            e.contains("Keep")
        with self.assertRaises(TypeError):
            e.contains("Keep", True)
        e.execute("begin")
        e.execute("Keep(2)")
        with self.assertRaises(EngineError):
            e.apply_facts([("Keep", 3)])
        self.assertFalse(e.contains("Keep", 2))
        e.execute("commit")
        self.assertTrue(e.contains("Keep", 2))

    def test_indexes_and_existence(self):
        e = self.e
        e.create_index("Watch", [0, 1, 2])
        self.assertEqual(e.tables(), [])
        with self.assertRaises(EngineError):
            e.apply(["Other(1)", "Watch(1,2)"])
        self.assertEqual(e.tables(), [])
        e.apply_facts([("Watch", t, x, "on", x) for x in range(4) for t in range(4)])
        e.apply(['Out(tag,t,x) :- Source(t,x), Watch(t,x,"on",tag)', "Source(1,2)", "Source(2,2)"])
        e.create_index("Out", [1, 2])
        for cols in [[], [0, 0], [0, 3]]:
            with self.assertRaises(EngineError):
                e.create_index("Out", cols)
        self.assertEqual(e.query("Out(tag,1,2)"), [{"tag": 2}])
        self.assertTrue(e.contains("Out", 2, 1, 2))
        self.assertFalse(e.contains("Out", 2, 1, 1))
        for pattern in ["Out(2,1,2)", "Out(2,2,1)", "Out(x,x,x)", "Out(x,1,x)",
                        "Out(_,1,_), Out(2,2,_)", "Out(x,1,_), Source(x,1)", "Missing(_)"]:
            self.assertEqual(e.exists(pattern), bool(e.query(pattern)))
        e.apply_facts(remove=[("Watch", 1, 2, "on", 2)])
        self.assertFalse(e.exists("Out(_,1,2)"))
        self.assertTrue(e.contains("Out", 2, 2, 2))

    def test_subscriptions_filter_net_changes_only(self):
        e = self.e
        e.subscribe(["Out"])
        out = [{"table": "Out", "row": [1]}]
        self.assertEqual(e.apply(["Mid(x) :- Source(x,_)", "Out(x) :- Mid(x)",
                                  "Source(1,2)", "Source(1,3)"])["added"], out)
        self.assertTrue(e.contains("Mid", 1))
        self.assertEqual(e.apply_facts(remove=[("Source", 1, 2)]), EMPTY)
        e.execute("begin")
        e.execute("-Source(1,3)")
        self.assertEqual(e.execute("commit")["removed"], out)
        e.subscribe([])
        self.assertEqual(e.apply_facts([("Source", 1, 4)]), EMPTY)
        self.assertTrue(e.contains("Out", 1))
        e.subscribe(["Out", "Mid"])
        self.assertEqual(e.execute("-Out(x) :- Mid(x)")["removed"], out)
        e.subscribe_all()
        self.assertEqual(len(e.apply_facts(remove=[("Source", 1, 4)])["removed"]), 2)

    def test_load_preserves_local_settings(self):
        with TemporaryDirectory() as folder:
            path = Path(folder) / "world.mud"
            e = self.e
            e.create_index("A", [0, 1])
            e.subscribe(["B"])
            e.apply(["A(1,2)", "B(x) :- A(x,2)"])
            e.save(path)
            e.load(path)
            self.assertEqual(e.execute("-A(1,2)")["removed"], [{"table": "B", "row": [1]}])
            other = Engine()
            other.load(path)
            self.assertEqual(len(other.execute("-A(1,2)")["removed"]), 2)
            bad = Engine()
            bad.execute("A(1)")
            bad.save(path)
            with self.assertRaises(EngineError):
                e.load(path)
            self.assertFalse(e.contains("A", 1, 2))

    def test_commit_threads(self):
        self.assertEqual(self.e.threads, 1)
        with self.assertRaises(EngineError):
            Engine(threads=0)
        e = Engine(threads=2)
        self.assertEqual(e.threads, 2)
        e.subscribe(["Out"])
        e.apply(["Out(x) :- A(x), B(x)", "Out(x) :- C(x)"])
        facts = [(table, x) for x in range(500) for table in ("A", "B")]
        delta = e.apply_facts(add=facts)
        self.assertEqual(len(delta["added"]), 500)
        self.assertEqual(e.apply_facts(add=[("C", x) for x in range(500)], remove=facts), EMPTY)
        self.assertTrue(e.contains("Out", 499))
        self.assertEqual(e.execute("-Out(x) :- C(x)")["removed"], delta["added"])
