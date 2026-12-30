import struct
import unittest

from resinten_mud import Engine, EngineError, _native

try:
    import pyarrow as pa
except ModuleNotFoundError:
    pa = None
else:
    from resinten_mud import arrow


@unittest.skipIf(pa is None, "install the arrow extra for buffer tests")
class ArrowTests(unittest.TestCase):
    def assert_groups(self, engine, table, columns, patterns):
        result = arrow.query_columns(engine, table, columns)
        offsets = result.offsets.to_pylist()
        self.assertEqual(len(offsets), len(patterns) + 1)
        self.assertEqual(offsets[0], 0)
        self.assertEqual(len(result.columns), sum(c is None for c in columns))
        for c in result.columns:
            c.validate(full=True)
            self.assertEqual(len(c), offsets[-1])
        if result.columns:
            rows = list(zip(*(c.to_pylist() for c in result.columns)))
        else:
            rows = [()] * offsets[-1]
        groups = [rows[a:b] for a, b in zip(offsets, offsets[1:])]
        self.assertEqual(groups, engine.query_many(table, patterns))
        return result

    def test_slices_updates_subscriptions_and_indexed_lookups(self):
        e, reference = Engine(), Engine()
        for db in (e, reference):
            db.create_index("Watch", [0, 1])
            db.execute("Out(t,k,x) :- Watch(t,k,x)")
            db.subscribe(["Out"])
        lo, hi = -(2**63), 2**63 - 1
        tenants = pa.array(["prefix", "é", "é", "", "suffix"]).slice(1, 3)
        keys = pa.array([0, lo, lo, hi, 0]).slice(1, 3)
        tags = pa.array(["猫", "β\0", "", "🎮", "end"], type=pa.large_string()).slice(1, 3)
        cols = [tenants, keys, tags]
        facts = [("Watch", "é", lo, "β\0"), ("Watch", "é", lo, ""), ("Watch", "", hi, "🎮")]
        for remove in (False, True):
            self.assertEqual(
                arrow.apply_columns(e, "Watch", add=cols, remove=cols if remove else None),
                reference.apply_facts(add=facts, remove=facts if remove else None),
            )
        self.assertEqual(e.query("Out(t,k,x)"), reference.query("Out(t,k,x)"))
        result = self.assert_groups(
            e, "Watch", [pa.array(["é", "missing", "é"]), pa.array([lo] * 3), None],
            [("é", lo, None), ("missing", lo, None), ("é", lo, None)],
        )
        self.assertEqual(result.offsets.to_pylist(), [0, 2, 2, 4])
        self.assert_groups(
            e, "Out", [None, keys, None], [(None, k, None) for k in keys.to_pylist()]
        )
        self.assert_groups(e, "Watch", [None] * 3, [(None, None, None)])
        self.assert_groups(
            e, "Watch", [tenants, keys, pa.array(["", "absent", "🎮"])],
            [("é", lo, ""), ("é", lo, "absent"), ("", hi, "🎮")],
        )
        self.assertEqual(
            arrow.apply_columns(e, "Watch", remove=cols), reference.apply_facts(remove=facts)
        )

    def test_mixed_output_and_buffer_lifetime(self):
        e = Engine()
        raw = bytearray(struct.pack("<q", 72))
        values = pa.Array.from_buffers(pa.int64(), 1, [None, pa.py_buffer(raw)])
        arrow.apply_columns(e, "A", add=[values])
        raw[0] = 1
        self.assertTrue(e.contains("A", 72))
        arrow.apply_columns(e, "A", add=[pa.array(["72", "猫"])])
        result = self.assert_groups(e, "A", [None], [(None,)])
        self.assertTrue(pa.types.is_union(result.columns[0].type))
        e.apply_facts(remove=[("A", 72), ("A", "72")])
        del e
        self.assertCountEqual(result.columns[0].to_pylist(), [72, "72", "猫"])
        for buf in result.offsets.buffers() + result.columns[0].buffers():
            if buf is not None:
                self.assertFalse(buf.is_mutable)

    def test_empty_and_nullary(self):
        e = Engine()
        empty = pa.Array.from_buffers(pa.int64(), 0, [None, None])
        arrow.apply_columns(e, "A", add=[empty, pa.array([], type=pa.string())])
        self.assertEqual(e.tables(), [])
        result = self.assert_groups(e, "A", [pa.array([1, 2]), None], [(1, None), (2, None)])
        self.assertEqual(result.columns[0].type, pa.null())
        e.apply_facts(add=[("A", 1, 2)])
        self.assert_groups(e, "A", [empty, None], [])
        arrow.apply_columns(e, "Flag", add=[])
        self.assertTrue(e.contains("Flag"))
        self.assert_groups(e, "Flag", [], [()])
        arrow.apply_columns(e, "Flag", remove=[])
        self.assertFalse(e.contains("Flag"))

    def test_invalid_input_aborts_whole_commit(self):
        e = Engine()
        e.apply_facts(add=[("A", 1, "ok")])
        remove = [pa.array([1]), pa.array(["ok"])]
        for bad in [pa.array([None], type=pa.int64()), pa.array([True]), pa.array([0.5]),
                    pa.chunked_array([[1]]), None, pa.array([1, 2])]:
            with self.assertRaises((ValueError, TypeError)):
                arrow.apply_columns(e, "A", remove=remove, add=[bad, remove[1]])
        with self.assertRaises(EngineError):
            arrow.query_columns(e, "A", [None])
        with self.assertRaises(EngineError):
            arrow.query_columns(e, "A", [pa.array([1, 2]), remove[1]])
        with self.assertRaises(ValueError):
            arrow.query_columns(e, "A", [pa.array([1, None]), None])
        for invalid in [(None, b"bad"), (struct.pack("<qq", 0, 1), b"\xff"),
                        (struct.pack("<qqq", 0, 1, 2), "é".encode()),
                        (struct.pack("<qqq", 0, 2, 1), b"ab")]:
            with self.assertRaises(EngineError):
                _native._apply_columns(e, "A", [invalid, (None, bytes(8))], None)
        self.assertTrue(e.contains("A", 1, "ok"))
