//! Native bindings for the same engine used by the CLI and Godot.
// Rust 1.98 backported LLVM #203680 to rust-objcopy. Keep the normal
// maturin strip pass so it also realigns output from affected Apple linkers.
#[cfg(target_os = "macos")]
#[rustversion::before(1.98)]
compile_error!("macOS Python wheels require Rust 1.98+ for Mach-O alignment. Run rustup update stable and build with RUSTUP_TOOLCHAIN=stable.");

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};
use pyo3::IntoPyObjectExt;
use serde_json::Value;
use std::path::PathBuf;

pyo3::create_exception!(_native, EngineError, PyValueError);

fn convert(py: Python<'_>, value: Value) -> PyResult<Py<PyAny>> {
    match value {
        Value::Null => Ok(py.None()),
        Value::Bool(v) => v.into_py_any(py),
        Value::String(v) => v.into_py_any(py),
        Value::Number(v) => match v.as_i64() {
            Some(i) => i.into_py_any(py),
            None => v
                .as_u64()
                .ok_or_else(|| EngineError::new_err("expected integer"))?
                .into_py_any(py),
        },
        Value::Array(items) => {
            let list = PyList::empty(py);
            for v in items {
                list.append(convert(py, v)?)?;
            }
            Ok(list.into_any().unbind())
        }
        Value::Object(items) => {
            let dict = PyDict::new(py);
            for (key, v) in items {
                dict.set_item(key, convert(py, v)?)?;
            }
            Ok(dict.into_any().unbind())
        }
    }
}

/// One independent, in-memory MUD world.
#[pyclass(module = "resinten_mud")]
struct Engine {
    world: mud::Engine,
}

#[pymethods]
impl Engine {
    #[new]
    fn new() -> Self {
        Self {
            world: mud::Engine::default(),
        }
    }

    #[getter]
    fn in_transaction(&self) -> bool {
        self.world.in_transaction()
    }

    /// Execute a single engine command and return the complete response.
    fn execute(&mut self, py: Python<'_>, command: &str) -> PyResult<Py<PyAny>> {
        let result = py
            .detach(|| self.world.execute(command))
            .map_err(EngineError::new_err)?;
        convert(py, result)
    }

    /// Apply fact and rule changes atomically. Return the net added and removed rows.
    fn apply(&mut self, py: Python<'_>, changes: Vec<String>) -> PyResult<Py<PyAny>> {
        let result = py
            .detach(|| {
                if self.world.in_transaction() {
                    return Err("apply requires no open transaction".to_owned());
                }
                self.world.execute("begin")?;
                for text in changes {
                    let line = text.trim();
                    let cmd = line.split_whitespace().next().unwrap_or("");
                    if line.starts_with('?')
                        || matches!(
                            cmd,
                            "begin"
                                | "commit"
                                | "rollback"
                                | "load"
                                | "save"
                                | "verify"
                                | "rules"
                                | "tables"
                        )
                    {
                        self.world.execute("rollback")?;
                        return Err("apply accepts only fact and rule changes".into());
                    }
                    self.world.execute(line)?;
                }
                self.world.execute("commit")
            })
            .map_err(EngineError::new_err)?;
        convert(py, result)
    }

    /// Return distinct variable bindings for a query, with or without a leading '?'.
    fn query(&mut self, py: Python<'_>, pattern: &str) -> PyResult<Py<PyAny>> {
        convert(py, self.rows(py, pattern)?)
    }

    /// Test whether a pattern has at least one match, including ground queries.
    fn exists(&mut self, py: Python<'_>, pattern: &str) -> PyResult<bool> {
        Ok(self
            .rows(py, pattern)?
            .as_array()
            .is_some_and(|rows| !rows.is_empty()))
    }

    #[pyo3(signature=(prefix=""))]
    fn tables(&mut self, py: Python<'_>, prefix: &str) -> PyResult<Py<PyAny>> {
        convert(
            py,
            self.world
                .execute(&format!("tables {prefix}"))
                .map_err(EngineError::new_err)?["tables"]
                .take(),
        )
    }

    #[pyo3(signature=(prefix=""))]
    fn rules(&mut self, py: Python<'_>, prefix: &str) -> PyResult<Py<PyAny>> {
        convert(
            py,
            self.world
                .execute(&format!("rules {prefix}"))
                .map_err(EngineError::new_err)?["rules"]
                .take(),
        )
    }

    /// Atomically save the current world to a native checkpoint.
    fn save(&self, py: Python<'_>, path: PathBuf) -> PyResult<()> {
        py.detach(|| self.world.save(path))
            .map_err(EngineError::new_err)
    }
    /// Restore a checkpoint, replacing this world only on success.
    fn load(&mut self, py: Python<'_>, path: PathBuf) -> PyResult<()> {
        py.detach(|| self.world.load(path))
            .map_err(EngineError::new_err)
    }
    /// Fully decode a checkpoint without modifying any world.
    #[staticmethod]
    fn verify(py: Python<'_>, path: PathBuf) -> PyResult<()> {
        py.detach(|| mud::Engine::verify(path))
            .map_err(EngineError::new_err)
    }
}

impl Engine {
    fn rows(&mut self, py: Python<'_>, pattern: &str) -> PyResult<Value> {
        let pattern = pattern.trim();
        let command = format!("?{}", pattern.strip_prefix('?').unwrap_or(pattern));
        Ok(py
            .detach(|| self.world.execute(&command))
            .map_err(EngineError::new_err)?["rows"]
            .take())
    }
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<Engine>()?;
    m.add("EngineError", m.py().get_type::<EngineError>())?;
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    Ok(())
}
