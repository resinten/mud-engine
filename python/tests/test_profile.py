import tempfile
import unittest
from pathlib import Path

from resinten_mud import Engine, EngineError


class TestProfiling(unittest.TestCase):
    def test_snapshots_and_lifetime(self):
        e = Engine()
        e.execute("Player(1)")
        self.assertFalse(e.profiling)
        self.assertIsNone(e.last_profile())
        e.set_profiling(True)
        self.assertIsNone(e.last_profile())
        e.apply_facts(add=[("Player", 2), ("Player", 2)])
        p = e.last_profile()
        self.assertEqual(p["staged_facts"], 1)
        self.assertEqual(p["rows_inserted"], 1)
        for key in ("python_input_ns", "python_output_ns", "staging_ns"):
            self.assertGreaterEqual(p[key], 0)
        p["added"] = 0
        self.assertEqual(e.last_profile()["added"], 1)
        before = e.last_profile()
        e.execute("begin")
        e.execute("Player(3)")
        with self.assertRaises(EngineError):
            e.set_profiling(False)
        e.execute("rollback")
        with self.assertRaises(EngineError):
            e.apply(["Player(4)", "Player(1, 2)"])
        e.execute("?Player(x)")
        self.assertEqual(e.last_profile(), before)
        e.reset_profile()
        self.assertTrue(e.profiling)
        self.assertIsNone(e.last_profile())
        e.apply(["Player(2)"])
        self.assertEqual(e.last_profile()["added"], 0)
        self.assertEqual(e.last_profile()["python_input_ns"], 0)
        self.assertEqual(before["added"], 1)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "world"
            e.save(path)
            e.execute("Player(5)")
            self.assertEqual(e.last_profile()["added"], 1)
            e.load(path)
            self.assertIsNone(e.last_profile())
            self.assertTrue(e.profiling)
        e.execute("Player(6)")
        e.set_profiling(False)
        self.assertIsNone(e.last_profile())

    def test_index_suggestions_follow_observed_waste(self):
        for threads in [1, 3]:
            e = Engine(threads=threads)
            e.execute("Out(t, x) :- Request(t, x), Watch(t, x, _)")
            keys = [(t, x) for t in range(16) for x in range(16)]
            requests = [("Request", *key) for key in keys]
            e.apply_facts(add=[("Watch", *key, 0) for key in keys])
            e.set_profiling(True)
            e.apply_facts(add=requests[:1])
            self.assertEqual(e.last_profile()["index_suggestions"], [])
            e.apply_facts(add=requests[1:])
            p = e.last_profile()
            self.assertEqual(p["candidate_rows"], 255 * 16)
            self.assertEqual(p["index_suggestions"], [
                {"table": "Watch", "columns": [0, 1], "broad_probes": 255}
            ])
            e.create_index("Watch", [1, 0])
            e.apply_facts(remove=requests)
            self.assertEqual(e.last_profile()["candidate_rows"], 256)
            self.assertEqual(e.last_profile()["index_suggestions"], [])

    def test_consolidation_and_nonselective_bindings(self):
        e = Engine()
        e.execute("Out(t, x) :- Request(t, x), Watch(t, x, _)")
        # All candidates match both columns. A composite would skip nothing.
        e.apply_facts(add=[("Watch", i, i, j) for i in range(16) for j in range(8)])
        e.set_profiling(True)
        e.apply_facts(add=[("Request", i, i) for i in range(16)])
        self.assertEqual(e.last_profile()["index_suggestions"], [])
        e.apply_facts(add=[("Watch", 1, 1, 9)], remove=[("Watch", 1, 1, 0)])
        p = e.last_profile()
        self.assertEqual(p["derivations"], 2)
        self.assertEqual(p["rows_inserted"], 1)
        self.assertEqual(p["rows_deleted"], 1)
        self.assertTrue(e.contains("Out", 1, 1))
