from importlib.metadata import version
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from resinten_mud import Engine, EngineError, __version__


class TestEngine(unittest.TestCase):
    def setUp(self):
        self.world = Engine()

    def test_install_and_native_types(self):
        self.assertEqual(__version__, version("resinten-mud"))
        self.world.execute('Player("雪", -9223372036854775808)')
        self.assertEqual(self.world.query("?Player(name, n)"), [{"name": "雪", "n": -(2**63)}])
        self.assertTrue(self.world.exists('Player("雪", _)'))
        self.assertFalse(Engine().exists('Player("雪", _)'))
        self.assertEqual(self.world.query('Player("雪", _)'), [{}])

    def test_incremental(self):
        delta = self.world.apply([
            'At("tom",1)', 'Exit(1,2)', 'CanGo(p,d) :- At(p,r), Exit(r,d)', 'At("tom",1)'
        ])
        self.assertEqual(len(delta["added"]), 3)
        self.assertEqual(self.world.query('CanGo("tom",d)'), [{"d": 2}])
        self.assertEqual(self.world.tables("Can"), [{"name": "CanGo", "count": 1, "arity": 2}])
        self.assertEqual(len(self.world.rules("Can")), 1)
        delta = self.world.execute("-Exit(1,2)")
        self.assertIn({"table": "CanGo", "row": ["tom", 2]}, delta["removed"])

    def test_atomicity(self):
        for invalid in ["A(1,2)", "commit", "rollback", "begin", "?A(x)", "load bad", "rules"]:
            with self.assertRaises(EngineError):
                self.world.apply(["A(1)", invalid])
            self.assertFalse(self.world.in_transaction)
            self.assertEqual(self.world.tables(), [])
        self.world.execute("begin")
        self.world.execute("A(2)")
        self.assertFalse(self.world.exists("A(2)"))
        with self.assertRaises(EngineError):
            self.world.apply(["A(3)"])
        self.assertTrue(self.world.in_transaction)
        self.world.execute("commit")
        self.assertTrue(self.world.exists("A(2)"))

    def test_checkpoint_and_recursion(self):
        self.world.apply(("Edge(1,2)", "Edge(2,3)", "Path(a,b) :- Edge(a,b)",
                          "Path(a,c) :- Path(a,b), Edge(b,c)"))
        with TemporaryDirectory() as folder:
            path = Path(folder) / "world.mud"
            self.world.save(path)
            Engine.verify(path)
            other = Engine()
            other.load(str(path))
            self.assertTrue(other.exists("Path(1,3)"))
            other.execute("-Edge(1,2)")
            self.assertFalse(other.exists("Path(1,3)"))
            path.write_bytes(b"corrupt")
            with self.assertRaises(EngineError):
                other.load(path)
            self.assertTrue(other.exists("Path(2,3)"))
