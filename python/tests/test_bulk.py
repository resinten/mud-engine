from itertools import product
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from resinten_mud import Engine, EngineError


class TestBulk(unittest.TestCase):
    def setUp(self):
        self.e = Engine(threads=2)
        self.e.create_index("Watch", [0, 1])
        self.e.subscribe([])
        self.e.execute("Out(x,y) :- Watch(x,y,_)")
        self.e.apply_facts(add=[
            ("Watch", "x", "y", "out2"),
            ("Watch", "x", "y", "out1"),
            ("Watch", "b", "c", "out3"),
            ("Watch", "x", "c", "out4"),
            ("Watch", "b", "y", "out5"),
        ])

    def test_order_duplicates_and_misses(self):
        pairs = [("x", "y"), ("z", "a"), ("b", "c"), ("x", "y")]
        self.assertEqual(self.e.contains_many("Out", pairs), [True, False, True, True])
        groups = self.e.query_many("Watch", ((*pair, None) for pair in pairs))
        self.assertEqual(groups, [[("out1",), ("out2",)], [], [("out3",)], groups[0]])
        self.assertIsNot(groups[0], groups[3])
        self.assertEqual(self.e.query_many("Out", pairs), [[()], [], [()], [()]])

    def test_independent_columns_and_mixed_shapes(self):
        patterns = [("x", None, None), (None, "c", None), (None, None, "out2"),
                    ("x", "c", "out2"), (None, None, None)]
        self.assertEqual(self.e.query_many("Watch", patterns), [
            [("c", "out4"), ("y", "out1"), ("y", "out2")],
            [("b", "out3"), ("x", "out4")],
            [("x", "y")],
            [],
            [("b", "c", "out3"), ("b", "y", "out5"), ("x", "c", "out4"),
             ("x", "y", "out1"), ("x", "y", "out2")],
        ])

    def test_typed_values_and_empty_rows(self):
        fields = ('"_",\n雪', "_", 1, "1", -(2**63), 2**63 - 1)
        self.e.apply_facts([("Data", *fields), ("Flag",)])
        self.assertEqual(self.e.query_many("Data", [(None,) * len(fields)]), [[fields]])
        self.assertEqual(self.e.contains_many("Data", [fields, fields[::-1]]), [True, False])
        self.assertEqual(self.e.query_many("Flag", [()]), [[()]])
        self.assertEqual(self.e.contains_many("Flag", [()]), [True])
        for op in [self.e.contains_many, self.e.query_many]:
            self.assertEqual(op("Watch", []), [])
        self.assertEqual(self.e.contains_many("Missing", [(1,), (2,)]), [False, False])
        self.assertEqual(self.e.query_many("Missing", [(None,), (1,)]), [[], []])
        self.assertEqual(self.e.tables("Missing"), [])

    def test_committed_state_and_restore(self):
        e = self.e
        e.create_index("Out", [0, 1])
        e.execute("begin")
        e.execute('-Watch("b","c","out3")')
        self.assertEqual(e.contains_many("Out", [("b", "c")]), [True])
        self.assertEqual(e.query_many("Watch", [("b", "c", None)]), [[("out3",)]])
        e.execute("commit")
        self.assertEqual(e.contains_many("Out", [("b", "c")]), [False])
        with TemporaryDirectory() as folder:
            path = Path(folder) / "bulk.mud"
            e.save(path)
            e.load(path)
        self.assertEqual(e.query_many("Watch", [("b", "c", None), ("x", "c", None)]),
                         [[], [("out4",)]])
        self.assertEqual(e.query_many("Out", [("b", None)]), [[("y",)]])

    def test_validation(self):
        e = self.e
        for op in [e.query_many, e.contains_many]:
            with self.assertRaises(EngineError):
                op("Out", [("x", "y"), ("b",)])
            with self.assertRaises(EngineError):
                op("bad-name", [])
            for row in [("x", False), ("x", 1.0), ("x", 2**63), ["x", "y"], "xy"]:
                with self.subTest(row=row), self.assertRaises((TypeError, OverflowError)):
                    op("Out", [row])
        with self.assertRaises(TypeError):
            e.contains_many("Out", [("x", None)])

    def test_all_binding_masks_match_scan_before_and_after_indexing(self):
        e = self.e
        rows = [r for r in product(range(4), repeat=4) if sum(r) % 3 == 0]
        e.apply_facts(("R", *r) for r in rows)
        patterns = list(product([None, 0, 1, 2, 3], repeat=4))
        expected = [[tuple(v for v, k in zip(row, p) if k is None) for row in rows
                     if all(k is None or v == k for v, k in zip(row, p))] for p in patterns]
        self.assertEqual(e.query_many("R", patterns), expected)
        e.create_index("R", [2, 0])
        e.create_index("R", [0, 1, 2])
        self.assertEqual(e.query_many("R", patterns), expected)

    def test_parallel_literal_dispatch_and_bulk_reads(self):
        e = self.e
        e.apply(['Grant(x,"read") :- Topic(x,"read",1)',
                 'Grant(x,"write") :- Topic(x,"write",1)',
                 'Grant(x,"read") :- Backup(x)',
                 'Grant(x,"any") :- Topic(x,_,_)'])
        e.create_index("Grant", [0, 1])
        e.subscribe(["Grant"])
        keys = [(i, "read") for i in range(256)]
        rows = [("Topic", i, "read", 1) for i in range(256)]
        self.assertEqual(len(e.apply_facts(rows)["added"]), 512)
        self.assertEqual(e.contains_many("Grant", keys), [True] * 256)
        self.assertEqual(e.query_many("Grant", [(0, None)]), [[("any",), ("read",)]])
        delta = e.apply_facts(add=[("Backup", i) for i in range(256)], remove=rows)
        self.assertEqual(len(delta["removed"]), 256)
        self.assertTrue(all(f["row"][1] == "any" for f in delta["removed"]))
        self.assertEqual(e.contains_many("Grant", keys), [True] * 256)
        e.execute('-Grant(x,"read") :- Backup(x)')
        self.assertEqual(e.contains_many("Grant", keys), [False] * 256)
