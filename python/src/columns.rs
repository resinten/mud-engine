//! Buffer bridge for the optional Arrow adapter. Python snapshots only the
//! selected slices. PyBackedBytes keeps immutable storage alive without the GIL.
use super::*;
use mud::{Scalar, ScalarRef};
use pyo3::pybacked::PyBackedBytes;

// A missing offset buffer denotes signed 64-bit values. Text uses absolute
// 64-bit offsets and just the byte range between the first and last offsets.
type Input = (Option<PyBackedBytes>, PyBackedBytes);

fn decode((offsets, data): &Input) -> Result<Vec<ScalarRef<'_>>, String> {
    let bytes = offsets.as_ref().unwrap_or(data);
    if bytes.len() % 8 != 0 {
        return Err("misaligned column buffer length".into());
    }
    let mut words = bytes
        .chunks_exact(8)
        .map(|word| i64::from_le_bytes(word.try_into().unwrap()));
    if offsets.is_none() {
        return Ok(words.map(ScalarRef::Int).collect());
    }
    let base = words
        .next()
        .filter(|&v| v >= 0)
        .ok_or("missing or negative first offset")?;
    let text = std::str::from_utf8(data).map_err(|_| "invalid UTF-8 column")?;
    let mut values = Vec::with_capacity(words.len());
    let mut start = 0;
    for raw in words {
        let end = raw
            .checked_sub(base)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or("invalid string offset")?;
        values.push(ScalarRef::Text(
            text.get(start..end).ok_or("invalid string range")?,
        ));
        start = end;
    }
    if start != text.len() {
        return Err("invalid final string offset".into());
    }
    Ok(values)
}

fn decode_batch(inputs: &[Input]) -> Result<Vec<Vec<ScalarRef<'_>>>, String> {
    inputs.iter().map(decode).collect()
}

#[pyfunction]
#[pyo3(signature=(engine, table, add, remove))]
pub(super) fn _apply_columns(
    py: Python<'_>,
    engine: &mut Engine,
    table: &str,
    add: Option<Vec<Input>>,
    remove: Option<Vec<Input>>,
) -> PyResult<Py<PyAny>> {
    let result = py
        .detach(|| {
            let add = add.as_deref().map(decode_batch).transpose()?;
            let remove = remove.as_deref().map(decode_batch).transpose()?;
            engine
                .world
                .apply_columns(table, add.as_deref(), remove.as_deref())
        })
        .map_err(EngineError::new_err)?;
    convert(py, result)
}

// PyO3 converts Vec<u8> to immutable Python bytes. Homogeneous columns
// need only the value buffers. Mixed columns also carry dense union tags
// and offsets into each of the two child arrays.
type Output = (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>);

fn encode(column: Vec<&Scalar>) -> Result<Output, String> {
    let ints = column
        .iter()
        .filter(|s| matches!(s, Scalar::Int(_)))
        .count();
    let strings = column.len() - ints;
    let mixed = ints != 0 && strings != 0;
    let mut numbers = Vec::with_capacity(ints * 8);
    let mut offsets = Vec::with_capacity((strings + 1) * 8);
    let mut text = Vec::new();
    let mut tags = Vec::new();
    let mut positions = Vec::new();
    offsets.extend_from_slice(&0i64.to_le_bytes());
    for value in column {
        if mixed {
            let (tag, position) = match value {
                Scalar::Int(_) => (0, numbers.len() / 8),
                Scalar::Text(_) => (1, offsets.len() / 8 - 1),
            };
            tags.push(tag);
            let index = i32::try_from(position).map_err(|_| "Arrow dense union offset overflow")?;
            positions.extend_from_slice(&index.to_le_bytes());
        }
        match value {
            Scalar::Int(v) => numbers.extend_from_slice(&v.to_le_bytes()),
            Scalar::Text(s) => {
                text.extend_from_slice(s.as_bytes());
                offsets.extend_from_slice(&(text.len() as i64).to_le_bytes());
            }
        }
    }
    Ok((numbers, offsets, text, tags, positions))
}

#[pyfunction]
pub(super) fn _query_columns(
    py: Python<'_>,
    engine: &Engine,
    table: &str,
    columns: Vec<Option<Input>>,
) -> PyResult<(Vec<u8>, Vec<Output>)> {
    py.detach(|| -> Result<_, String> {
        let inputs = columns
            .iter()
            .map(|c| c.as_ref().map(decode).transpose())
            .collect::<Result<Vec<_>, _>>()?;
        let (offsets, values) = engine.world.query_columns(table, &inputs)?;
        let offsets = offsets
            .into_iter()
            .flat_map(|v| (v as i64).to_le_bytes())
            .collect();
        let values = values
            .into_iter()
            .map(encode)
            .collect::<Result<Vec<_>, _>>()?;
        Ok((offsets, values))
    })
    .map_err(EngineError::new_err)
}
