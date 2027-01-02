import copy
import unittest

from resinten_mud.inventory import Inventory


class Items(unittest.TestCase):
    def setUp(self):
        self.defs = {
            "bag": {"capacity": 2},
            "case": {"capacity": 1, "accepts": ["tool"]},
            "tool": {"slots": {"one": ["right"], "two": ["left", "right"]}},
        }
        self.inv = Inventory(self.defs, {}, ["a", "b"])

    def test_transfer_restore_and_cycle(self):
        s = self.inv
        outer = s.add("bag", "a", owner="a")
        inner = s.add("bag", outer)
        s.move(outer, "b")
        with self.assertRaises(ValueError):
            s.move(outer, inner)
        with self.assertRaises(ValueError):
            s.consume(outer)
        restored = Inventory(self.defs, copy.deepcopy(s.rows), s.roots)
        self.assertEqual(restored.root(inner), "b")
        self.assertIn(("OwnedBy", outer, "a"), set(restored.facts()))
        broken = copy.deepcopy(s.rows)
        broken[outer]["parent"] = inner
        with self.assertRaises(ValueError):
            Inventory(self.defs, broken, s.roots)

    def test_slots_and_capacity(self):
        s = self.inv
        first, second = s.add("tool", "a"), s.add("tool", "a")
        s.move(first, "a", slot="two")
        self.assertFalse(s.fits(second, "a", "one"))
        case = s.add("case", "a")
        with self.assertRaises(ValueError):
            s.add("bag", case)
        s.move(first, case)
        s.move(second, "a", slot="one")
        with self.assertRaises(ValueError):
            s.move(second, case)
        self.assertEqual(s.contents(case), [first])
        self.assertEqual(s.rows[second]["slot"], "one")
        s.consume(first)
        self.assertTrue(s.fits(second, case))
