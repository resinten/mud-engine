//! Native bindings for the same engine used by the CLI and Godot.
// Rust 1.98 backported LLVM #203680 to rust-objcopy. Keep the normal
// maturin strip pass so it also realigns output from affected Apple linkers.
#[cfg(target_os = "macos")]
#[rustversion::before(1.98)]
compile_error!("macOS Python wheels require Rust 1.98+ for Mach-O alignment. Run rustup update stable and build with RUSTUP_TOOLCHAIN=stable.");

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyInt, PyList, PyString, PyTuple};
use pyo3::IntoPyObjectExt;
use serde_json::Value;
use std::path::PathBuf;
use std::time::Instant;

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

fn borrowed_scalar<'a>(value: Borrowed<'a, '_, PyAny>) -> PyResult<mud::ScalarRef<'a>> {
    if value.is_instance_of::<PyString>() {
        Ok(mud::ScalarRef::Text(value.extract()?))
    } else if value.is_instance_of::<PyInt>() && !value.is_instance_of::<PyBool>() {
        Ok(mud::ScalarRef::Int(value.extract()?))
    } else {
        Err(PyTypeError::new_err(
            "fact values must be strings or signed 64-bit integers",
        ))
    }
}

fn scalar(value: Bound<'_, PyAny>) -> PyResult<mud::Scalar> {
    Ok(match borrowed_scalar(value.as_borrowed())? {
        mud::ScalarRef::Text(s) => mud::Scalar::Text(s.to_owned()),
        mud::ScalarRef::Int(n) => mud::Scalar::Int(n),
    })
}

// Hold references to the immutable tuples, including those yielded by
// generators, so their strings stay alive while the GIL is released.
fn tuples<'py>(rows: &Bound<'py, PyAny>) -> PyResult<Vec<Bound<'py, PyTuple>>> {
    rows.try_iter()?
        .map(|item| Ok(item?.cast_into::<PyTuple>()?))
        .collect()
}

fn input_rows<'a, 'py, T>(
    rows: &'a [Bound<'py, PyTuple>],
    field: impl Fn(Borrowed<'a, 'py, PyAny>) -> PyResult<T>,
) -> PyResult<Vec<Vec<T>>> {
    let mut inputs = Vec::with_capacity(rows.len());
    for row in rows {
        let mut fields = Vec::with_capacity(row.len());
        for v in row.iter_borrowed() {
            fields.push(field(v)?);
        }
        inputs.push(fields);
    }
    Ok(inputs)
}

fn facts(rows: Option<&Bound<'_, PyAny>>) -> PyResult<Vec<mud::Fact>> {
    let Some(rows) = rows else {
        return Ok(Vec::new());
    };
    rows.try_iter()?
        .map(|item| {
            let item = item?;
            let mut row = item.cast::<PyTuple>()?.iter();
            let name = row
                .next()
                .ok_or_else(|| PyTypeError::new_err("expected (table, *values)"))?;
            Ok(mud::Fact(
                name.extract()?,
                row.map(scalar).collect::<PyResult<_>>()?,
            ))
        })
        .collect()
}

fn tuple_rows<'py>(py: Python<'py>, rows: Vec<Vec<&mud::Scalar>>) -> PyResult<Bound<'py, PyList>> {
    let matches = PyList::empty(py);
    for row in rows {
        let fields = row.into_iter().map(|field| match field {
            mud::Scalar::Text(s) => PyString::new(py, s).into_any(),
            mud::Scalar::Int(n) => n.into_pyobject(py).unwrap().into_any(),
        });
        matches.append(PyTuple::new(py, fields)?)?;
    }
    Ok(matches)
}

fn tuple_groups<'py>(
    py: Python<'py>,
    groups: Vec<Vec<Vec<&mud::Scalar>>>,
) -> PyResult<Bound<'py, PyList>> {
    let result = PyList::empty(py);
    for group in groups {
        result.append(tuple_rows(py, group)?)?;
    }
    Ok(result)
}

/// A reusable join over the current committed data of its originating engine.
#[pyclass(module = "resinten_mud", frozen)]
struct PreparedQuery {
    engine: Py<Engine>,
    plan: mud::PreparedQuery,
}

#[pymethods]
impl PreparedQuery {
    #[getter]
    fn parameters(&self) -> Vec<String> {
        self.plan.parameters().to_vec()
    }

    #[getter]
    fn columns(&self) -> Vec<String> {
        self.plan.columns().to_vec()
    }

    /// Bind one string or integer per parameter and return distinct output tuples.
    #[pyo3(signature=(*values))]
    fn query<'py>(
        &self,
        py: Python<'py>,
        values: &Bound<'py, PyTuple>,
    ) -> PyResult<Bound<'py, PyList>> {
        let inputs = values
            .iter_borrowed()
            .map(borrowed_scalar)
            .collect::<PyResult<Vec<_>>>()?;
        let engine = self.engine.try_borrow(py)?;
        let world = &engine.world;
        let rows = py
            .detach(|| self.plan.query(world, &inputs))
            .map_err(EngineError::new_err)?;
        tuple_rows(py, rows)
    }

    /// Run a batch of parameter tuples in order, including empty result groups.
    fn query_many<'py>(
        &self,
        py: Python<'py>,
        rows: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let rows = tuples(rows)?;
        let inputs = input_rows(&rows, borrowed_scalar)?;
        let engine = self.engine.try_borrow(py)?;
        let world = &engine.world;
        let groups = py
            .detach(|| self.plan.query_many(world, &inputs))
            .map_err(EngineError::new_err)?;
        tuple_groups(py, groups)
    }
}

/// One independent, in-memory MUD world.
#[pyclass(module = "resinten_mud")]
struct Engine {
    world: mud::Engine,
    python_input_ns: u64,
    python_output_ns: u64,
}

#[pymethods]
impl Engine {
    #[new]
    #[pyo3(signature=(threads=1))]
    fn new(py: Python<'_>, threads: usize) -> PyResult<Self> {
        let world = py
            .detach(|| mud::Engine::with_threads(threads))
            .map_err(EngineError::new_err)?;
        Ok(Self {
            world,
            python_input_ns: 0,
            python_output_ns: 0,
        })
    }

    #[getter]
    fn threads(&self) -> usize {
        self.world.threads()
    }

    #[getter]
    fn in_transaction(&self) -> bool {
        self.world.in_transaction()
    }

    /// Enable or disable per-commit diagnostics between transactions.
    fn set_profiling(&mut self, enabled: bool) -> PyResult<()> {
        self.world
            .set_profiling(enabled)
            .map_err(EngineError::new_err)
    }

    #[getter]
    fn profiling(&self) -> bool {
        self.world.profiling()
    }

    /// Return a detached snapshot of the last profiled commit, or None.
    fn last_profile(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let Some(mut report) = self.world.last_profile() else {
            return Ok(py.None());
        };
        report["python_input_ns"] = self.python_input_ns.into();
        report["python_output_ns"] = self.python_output_ns.into();
        convert(py, report)
    }

    /// Clear the snapshot without disabling profiling.
    fn reset_profile(&mut self) {
        self.world.reset_profile();
    }

    /// Execute a single engine command and return the complete response.
    fn execute(&mut self, py: Python<'_>, command: &str) -> PyResult<Py<PyAny>> {
        let result = py
            .detach(|| self.world.execute(command))
            .map_err(EngineError::new_err)?;
        self.response(py, result, 0)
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
                                | "compact"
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
        self.response(py, result, 0)
    }

    /// Atomically apply (table, *values) tuples. Removals precede additions.
    #[pyo3(signature=(add=None, remove=None))]
    fn apply_facts(
        &mut self,
        py: Python<'_>,
        add: Option<&Bound<'_, PyAny>>,
        remove: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Py<PyAny>> {
        let start = self.world.profiling().then(Instant::now);
        let (add, remove) = (facts(add)?, facts(remove)?);
        let input_ns = start.map_or(0, |t| t.elapsed().as_nanos() as u64);
        let result = py
            .detach(|| self.world.apply_facts(add, remove))
            .map_err(EngineError::new_err)?;
        self.response(py, result, input_ns)
    }

    /// Test one committed row directly, including derived rows.
    #[pyo3(signature=(table, *values))]
    fn contains(&self, table: &str, values: &Bound<'_, PyTuple>) -> PyResult<bool> {
        let fields = values.iter().map(scalar).collect::<PyResult<Vec<_>>>()?;
        self.world
            .contains(table, &fields)
            .map_err(EngineError::new_err)
    }

    /// Test complete row tuples in order with a single batch of hash probes.
    fn contains_many(
        &self,
        py: Python<'_>,
        table: &str,
        rows: &Bound<'_, PyAny>,
    ) -> PyResult<Vec<bool>> {
        let rows = tuples(rows)?;
        let inputs = input_rows(&rows, borrowed_scalar)?;
        py.detach(|| self.world.contains_many(table, &inputs))
            .map_err(EngineError::new_err)
    }

    /// Return a list of matching tuples per pattern. Each None projects one column.
    fn query_many<'py>(
        &self,
        py: Python<'py>,
        table: &str,
        patterns: &Bound<'_, PyAny>,
    ) -> PyResult<Bound<'py, PyList>> {
        let patterns = tuples(patterns)?;
        let inputs = input_rows(&patterns, |v| {
            if v.is_none() {
                Ok(None)
            } else {
                borrowed_scalar(v).map(Some)
            }
        })?;
        let groups = py
            .detach(|| self.world.query_many(table, &inputs))
            .map_err(EngineError::new_err)?;
        drop(inputs);
        drop(patterns);
        tuple_groups(py, groups)
    }

    /// Compile a join once. Parameters name existing variables in argument order.
    #[pyo3(signature=(pattern, parameters=None))]
    fn prepare(
        slf: PyRef<'_, Self>,
        pattern: &str,
        parameters: Option<Vec<String>>,
    ) -> PyResult<PreparedQuery> {
        let names = parameters.unwrap_or_default();
        let inputs = names.iter().map(String::as_str).collect::<Vec<_>>();
        let plan = slf
            .world
            .prepare(pattern, &inputs)
            .map_err(EngineError::new_err)?;
        Ok(PreparedQuery {
            engine: slf.into(),
            plan,
        })
    }

    /// Create a zero-based equality index for joins and queries.
    fn create_index(&mut self, py: Python<'_>, table: &str, columns: Vec<usize>) -> PyResult<()> {
        py.detach(|| self.world.create_index(table, columns))
            .map_err(EngineError::new_err)
    }

    /// Replace the set of tables included in commit deltas.
    fn subscribe(&mut self, tables: Vec<String>) -> PyResult<()> {
        self.world.subscribe(tables).map_err(EngineError::new_err)
    }

    /// Restore the default of returning all commit deltas.
    fn subscribe_all(&mut self) {
        self.world.subscribe_all()
    }

    /// Return distinct variable bindings for a query, with or without a leading '?'.
    fn query(&mut self, py: Python<'_>, pattern: &str) -> PyResult<Py<PyAny>> {
        convert(py, self.rows(py, pattern)?)
    }

    /// Test whether a pattern has at least one match, including ground queries.
    fn exists(&mut self, py: Python<'_>, pattern: &str) -> PyResult<bool> {
        py.detach(|| self.world.exists(pattern))
            .map_err(EngineError::new_err)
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

    /// Reclaim unused interned values synchronously between transactions.
    fn compact(&mut self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let report = py
            .detach(|| self.world.compact())
            .map_err(EngineError::new_err)?;
        let result = PyDict::new(py);
        result.set_item("symbols_before", report.symbols_before)?;
        result.set_item("symbols_after", report.symbols_after)?;
        result.set_item("reclaimed", report.reclaimed())?;
        Ok(result.into_any().unbind())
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
    fn response(&mut self, py: Python<'_>, result: Value, input_ns: u64) -> PyResult<Py<PyAny>> {
        if !self.world.profiling() || result.get("added").is_none() {
            return convert(py, result);
        }
        self.python_input_ns = input_ns;
        let start = Instant::now();
        let delta = convert(py, result);
        self.python_output_ns = start.elapsed().as_nanos() as u64;
        delta
    }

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
    m.add_class::<PreparedQuery>()?;
    m.add("EngineError", m.py().get_type::<EngineError>())?;
    m.add(
        "__version__",
        env!("CARGO_PKG_VERSION").replace("-dev.", ".dev"),
    )?;
    Ok(())
}
