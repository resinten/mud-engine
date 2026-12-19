"""Incremental Datalog for Python, powered by the Rust MUD engine."""

from ._native import Engine, EngineError, __version__

__all__ = ["Engine", "EngineError", "__version__"]
