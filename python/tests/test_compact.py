import unittest

from resinten_mud import Engine, EngineError


class TestCompaction(unittest.TestCase):
    def test_reclaimed_values_and_reusable_handles(self):
        e = Engine(threads=2)
        e.create_index("Watch", [0, 1])
        e.subscribe(["Out"])
        e.apply(['Temp("gone")', 'Out(x) :- Watch("t", x, _), Enabled(x)'])
        e.apply_facts(add=[("Watch", "t", 1, "猫"), ("Enabled", 1)],
                      remove=[("Temp", "gone")])
        query = e.prepare('Watch("t", x, tag), Out(x)', ["x"])
        self.assertEqual(query.query(1), [("猫",)])
        self.assertEqual(e.compact(), {"symbols_before": 4, "symbols_after": 3, "reclaimed": 1})
        self.assertEqual(e.threads, 2)
        self.assertEqual(query.query_many([(1,), (2,)]), [[("猫",)], []])
        self.assertEqual(e.query_many("Watch", [("t", 1, None)]), [[("猫",)]])
        self.assertEqual(e.execute("compact")["reclaimed"], 0)
        self.assertEqual(e.apply_facts(remove=[("Enabled", 1)]),
                         {"added": [], "removed": [{"table": "Out", "row": [1]}]})
        self.assertEqual(query.query(1), [])

    def test_transaction_safety(self):
        e = Engine()
        e.execute("begin")
        e.execute("A(1)")
        with self.assertRaises(EngineError):
            e.compact()
        self.assertTrue(e.in_transaction)
        e.execute("commit")
        with self.assertRaises(EngineError):
            e.apply(["A(2)", "compact"])
        self.assertEqual(e.query("A(x)"), [{"x": 1}])
        self.assertFalse(e.in_transaction)
