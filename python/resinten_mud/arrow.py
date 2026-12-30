"""Opt-in PyArrow adapter. Install with pip install 'resinten-mud[arrow]'."""
from __future__ import annotations

import struct
import sys
from typing import TYPE_CHECKING, NamedTuple, Sequence

import pyarrow as pa

from . import Engine
from ._native import _apply_columns, _query_columns

if TYPE_CHECKING:
    from . import _Delta

if sys.byteorder != "little":
    raise ImportError("the MUD Arrow adapter requires a little-endian platform")


class GroupedRows(NamedTuple):
    """Immutable Arrow buffers. Group i spans offsets[i] to offsets[i+1]."""

    offsets: pa.Int64Array
    columns: tuple[pa.Array, ...]


def _snapshot(column: pa.Array) -> tuple[bytes | None, bytes]:
    if not isinstance(column, pa.Array):
        raise TypeError("expected a PyArrow Array, use combine_chunks() for chunked data")
    if column.null_count:
        raise ValueError("null cells are unsupported, use None for a whole query column")
    column.validate()
    if pa.types.is_int64(column.type):
        if not len(column):
            return None, b""
        data = column.buffers()[1]
        return None, data.slice(column.offset * 8, len(column) * 8).to_pybytes()
    if pa.types.is_string(column.type):
        column = column.cast(pa.large_string())
    if not pa.types.is_large_string(column.type):
        raise TypeError("expected int64, string or large_string columns")
    _, offsets, data = column.buffers()
    raw = offsets.slice(column.offset * 8, (len(column) + 1) * 8).to_pybytes()
    start = struct.unpack_from("<q", raw)[0]
    stop = struct.unpack_from("<q", raw, len(raw) - 8)[0]
    if not 0 <= start <= stop <= data.size:
        raise ValueError("invalid string slice")
    return raw, data.slice(start, stop - start).to_pybytes()


def apply_columns(
    engine: Engine,
    table: str,
    *,
    add: Sequence[pa.Array] | None = None,
    remove: Sequence[pa.Array] | None = None,
) -> _Delta:
    """Commit columns for one table. Removals precede additions."""
    adds = None if add is None else [_snapshot(c) for c in add]
    removes = None if remove is None else [_snapshot(c) for c in remove]
    return _apply_columns(engine, table, adds, removes)


def _int64(data: bytes) -> pa.Int64Array:
    return pa.Array.from_buffers(pa.int64(), len(data) // 8, [None, pa.py_buffer(data)])


def _output(buffers: tuple[bytes, bytes, bytes, bytes, bytes]) -> pa.Array:
    numbers, offsets, text, tags, positions = buffers
    if len(offsets) == 8:
        return _int64(numbers) if numbers else pa.nulls(0)
    strings = pa.Array.from_buffers(
        pa.large_string(), len(offsets) // 8 - 1, [None, pa.py_buffer(offsets), pa.py_buffer(text)]
    )
    if not tags:
        return strings
    return pa.UnionArray.from_dense(
        pa.Array.from_buffers(pa.int8(), len(tags), [None, pa.py_buffer(tags)]),
        pa.Array.from_buffers(pa.int32(), len(tags), [None, pa.py_buffer(positions)]),
        [_int64(numbers), strings],
        field_names=["integer", "text"],
    )


def query_columns(
    engine: Engine, table: str, columns: Sequence[pa.Array | None]
) -> GroupedRows:
    """Run one lookup per input row. None projects that column in every group."""
    inputs = [None if c is None else _snapshot(c) for c in columns]
    offsets, results = _query_columns(engine, table, inputs)
    return GroupedRows(_int64(offsets), tuple(_output(c) for c in results))
