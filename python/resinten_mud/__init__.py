"""Incremental Datalog for Python, powered by the Rust MUD engine."""

from ._native import Engine, EngineError, PreparedQuery, __version__

__all__ = ["Engine", "EngineError", "PreparedQuery", "__version__"]
