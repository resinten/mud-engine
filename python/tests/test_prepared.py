import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from resinten_mud import Engine, EngineError, PreparedQuery


class TestPrepared(unittest.TestCase):
    def test_join_matches_text_across_indexes_and_commits(self):
        e = Engine()
        pattern = '?Watch(t,x,tag,_), Policy(t,tag,action), Active(t,"yes").'
        q = e.prepare(pattern, parameters=["x", "t"])
        self.assertIsInstance(q, PreparedQuery)
        self.assertEqual(q.parameters, ["x", "t"])
        self.assertEqual(q.columns, ["action", "tag"])
        tenant = 'a"), Other(x)\n雪\\'
        keys = [(1, tenant), (777, tenant), ("1", tenant), (1, tenant)]
        self.assertEqual(q.query_many(keys), [[], [], [], []])
        self.assertEqual(e.tables(), [])
        e.apply_facts([
            ("Watch", tenant, 1, "read", 1), ("Watch", tenant, 1, "read", 2),
            ("Watch", tenant, "1", "write", 3), ("Active", tenant, "no"),
            ("Policy", tenant, "read", 2), ("Policy", tenant, "read", 10),
            ("Policy", tenant, "write", "_"),
        ])
        self.assertEqual(q.query(1, tenant), [])
        e.execute("begin")
        e.execute(f'Active({json.dumps(tenant)},"yes")')
        self.assertEqual(q.query(1, tenant), [])
        e.execute("commit")
        expected = []
        for x, t in keys:
            literal = json.dumps(t)
            rows = e.query(f'Watch({literal},{json.dumps(x)},tag,_), '
                           f'Policy({literal},tag,action), Active({literal},"yes")')
            expected.append([(r["action"], r["tag"]) for r in rows])
        self.assertEqual(expected[0], [(10, "read"), (2, "read")])
        self.assertEqual(expected[2], [("_", "write")])
        self.assertEqual(q.query_many(iter(keys)), expected)
        e.create_index("Watch", [1, 0])
        self.assertEqual(q.query_many(keys), expected)
        e.apply_facts(remove=[("Policy", tenant, "read", 2)])
        self.assertEqual(q.query(1, tenant), [(10, "read")])

    def test_plan_rebinds_after_load_and_checks_arity(self):
        e = Engine()
        e.apply(['Item(1,"blue")', 'Item(2,"red")'])
        q = e.prepare('Item(x,"red")')
        self.assertEqual(q.query(), [(2,)])
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "state.mud"
            other = Engine()
            other.apply(['Colors("red")', 'Item(3,"red")', 'Item(2,"blue")'])
            other.save(path)
            e.load(path)
            self.assertEqual(q.query_many([(), ()]), [[(3,)], [(3,)]])
            incompatible = Engine()
            incompatible.apply(["Item(42)"])
            incompatible.save(path)
            e.load(path)
            with self.assertRaises(EngineError):
                q.query()
            other.save(path)
            e.load(path)
            self.assertEqual(q.query(), [(3,)])

    def test_ground_and_repeated_slots(self):
        e = Engine()
        q = e.prepare("Equal(x,x), Flag()", ["x"])
        e.apply_facts([("Flag",), ("Equal", 1, 2), ("Equal", 2, 2)])
        self.assertEqual(q.columns, [])
        self.assertEqual(q.query_many([(1,), (2,), (2,)]), [[], [()], [()]])
        self.assertEqual(q.query_many([]), [])
        # A prepared handle keeps its originating world alive.
        del e
        self.assertEqual(q.query(2), [()])

    def test_invalid_queries_and_typed_inputs(self):
        e = Engine()
        for text, names in [("A(x)", ["y"]), ("A(x)", ["x", "x"]), ("A(_)", ["_"]),
                            ("A(x),A(x,y)", []), ("-A(x)", []), ("A(x) :- B(x)", [])]:
            with self.subTest(text=text), self.assertRaises(EngineError):
                e.prepare(text, names)
        q = e.prepare("A(x,y)", ["x"])
        for value in [True, None, 1.5, 2**63, -2**63-1]:
            with self.assertRaises((TypeError, OverflowError)):
                q.query(value)
            with self.assertRaises((TypeError, OverflowError)):
                q.query_many([(1,), (value,)])
        with self.assertRaises(TypeError):
            q.query_many([[1]])
        with self.assertRaises(EngineError):
            q.query_many([(1,), (2, 3)])
        with self.assertRaises(EngineError):
            q.query()
        e.apply_facts([("A", -(2**63), 1), ("A", 2**63-1, 2)])
        self.assertEqual(q.query_many([(-(2**63),), (2**63-1,)]), [[(1,)], [(2,)]])
