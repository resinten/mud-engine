//! Godot values at the binding boundary. Never round-trip through JSON text.
use godot::prelude::*;
use mud::{Fact, Scalar, ScalarRef};
use serde_json::Value;

pub type Result<T> = std::result::Result<T, String>;

pub fn finish<T: ToGodot>(error: &mut GString, result: Result<T>) -> Variant {
    match result {
        Ok(value) => {
            *error = GString::new();
            value.to_variant()
        }
        Err(message) => {
            *error = message.into();
            Variant::nil()
        }
    }
}

// GString truncates at NUL. Preserve the full UTF-8 value when a
// checkpoint or a quoted literal supplies such an identifier.
fn text(s: &str) -> Variant {
    if s.contains('\0') {
        PackedByteArray::from(s.as_bytes()).to_variant()
    } else {
        s.to_variant()
    }
}

pub fn convert(value: Value) -> Variant {
    match value {
        Value::Null => Variant::nil(),
        Value::Bool(x) => x.to_variant(),
        Value::Number(x) => x.as_i64().expect("signed engine integer").to_variant(),
        Value::String(s) => text(&s),
        Value::Array(items) => items
            .into_iter()
            .map(convert)
            .collect::<VariantArray>()
            .to_variant(),
        Value::Object(items) => {
            let mut dict = Dictionary::new();
            for (key, v) in items {
                dict.set(key, convert(v));
            }
            dict.to_variant()
        }
    }
}

// Godot's typed arrays carry runtime element metadata. Copy the outer
// container into an untyped array only when the caller passed a typed array.
pub fn array(v: &Variant) -> Result<VariantArray> {
    if let Ok(items) = v.try_to::<VariantArray>() {
        return Ok(items);
    }
    if v.get_type() != VariantType::ARRAY {
        return Err("expected an Array".into());
    }
    let items = VariantArray::new().to_variant();
    items.call("assign", std::slice::from_ref(v));
    Ok(items.to())
}

fn string(v: Variant) -> Result<String> {
    v.try_to::<GString>()
        .map(|s| s.to_string())
        .map_err(|_| "expected a String".into())
}

pub fn strings(input: &Variant) -> Result<Vec<String>> {
    array(input)?.iter_shared().map(string).collect()
}

pub fn columns(input: &Variant) -> Result<Vec<usize>> {
    array(input)?
        .iter_shared()
        .map(|v| {
            v.try_to::<i64>()
                .ok()
                .and_then(|n| n.try_into().ok())
                .ok_or_else(|| "expected a nonnegative integer column".into())
        })
        .collect()
}

fn scalar(v: Variant) -> Result<Scalar> {
    match v.get_type() {
        VariantType::STRING => Ok(Scalar::Text(string(v)?)),
        VariantType::INT => Ok(Scalar::Int(v.to())),
        VariantType::PACKED_BYTE_ARRAY => {
            let bytes = v.to::<PackedByteArray>();
            let s = std::str::from_utf8(bytes.as_slice()).map_err(|_| "invalid UTF-8 field")?;
            Ok(Scalar::Text(s.to_owned()))
        }
        _ => Err("expected a String, UTF-8 PackedByteArray or signed integer".into()),
    }
}

pub fn facts(input: &Variant) -> Result<Vec<Fact>> {
    array(input)?
        .iter_shared()
        .map(|item| {
            let row = array(&item)?;
            let mut fields = row.iter_shared();
            let name = string(fields.next().ok_or("expected [table, ...values]")?)?;
            Ok(Fact(name, fields.map(scalar).collect::<Result<_>>()?))
        })
        .collect()
}

pub fn row(input: &Variant) -> Result<Vec<Scalar>> {
    array(input)?.iter_shared().map(scalar).collect()
}

pub fn batch<T>(
    input: &Variant,
    run: impl FnOnce(&[Vec<ScalarRef<'_>>]) -> Result<T>,
) -> Result<T> {
    let rows = array(input)?
        .iter_shared()
        .map(|r| row(&r))
        .collect::<Result<Vec<_>>>()?;
    let keys = rows
        .iter()
        .map(|r| r.iter().map(ScalarRef::from).collect())
        .collect::<Vec<_>>();
    run(&keys)
}

pub fn project(engine: &mud::Engine, table: &str, input: &Variant) -> Result<VariantArray> {
    let rows = array(input)?
        .iter_shared()
        .map(|item| {
            array(&item)?
                .iter_shared()
                .map(|v| {
                    if v.is_nil() {
                        Ok(None)
                    } else {
                        scalar(v).map(Some)
                    }
                })
                .collect::<Result<Vec<_>>>()
        })
        .collect::<Result<Vec<_>>>()?;
    let patterns = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|s| s.as_ref().map(ScalarRef::from))
                .collect()
        })
        .collect::<Vec<_>>();
    engine.query_many(table, &patterns).map(groups)
}

pub fn rows(values: Vec<Vec<&Scalar>>) -> VariantArray {
    values
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|field| match field {
                    Scalar::Text(s) => text(s),
                    Scalar::Int(i) => i.to_variant(),
                })
                .collect::<VariantArray>()
                .to_variant()
        })
        .collect()
}

pub fn groups(values: Vec<Vec<Vec<&Scalar>>>) -> VariantArray {
    values
        .into_iter()
        .map(|group| rows(group).to_variant())
        .collect()
}

pub fn path(file: GString) -> Result<String> {
    let name = file.to_string();
    if name.is_empty() {
        return Err("expected a checkpoint path".into());
    }
    if !name.starts_with("user://") && !name.starts_with("res://") {
        return Ok(name);
    }
    // ProjectSettings is outside the minimal godot-rust API surface.
    let mut settings = godot::classes::Engine::singleton()
        .get_singleton("ProjectSettings")
        .ok_or("ProjectSettings unavailable")?;
    string(settings.call("globalize_path", &[file.to_variant()]))
}
