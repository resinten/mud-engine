//! Version 1 of the typed API. See mud.h for the caller's pointer contract.
//! The only input borrows that cross a call are opaque engine/plan handles.
use crate::{Engine, Fact, PreparedQuery, Result, Scalar, ScalarRef};
use serde_json::Value;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::{ptr, slice, str};

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MudStr {
    data: *const u8,
    len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MudValue {
    kind: u32,
    integer: i64,
    text: MudStr,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MudRow {
    values: *const MudValue,
    len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MudFact {
    table: MudStr,
    row: MudRow,
}

#[repr(C)]
#[derive(Default)]
pub struct MudView {
    error: MudStr,
    rows: *const MudFact,
    row_count: usize,
    offsets: *const usize,
    group_count: usize,
    hits: *const u8,
    hit_count: usize,
}

// Nonempty spans must point into a single live, readable allocation supplied
// by the caller. Never construct a Rust slice from a null pointer, even for [].
unsafe fn span<'a, T>(data: *const T, len: usize) -> Result<&'a [T]> {
    if len == 0 {
        return Ok(&[]);
    }
    if data.is_null() || !data.is_aligned() || len > isize::MAX as usize / size_of::<T>() {
        return Err("invalid input span".into());
    }
    Ok(slice::from_raw_parts(data, len))
}

impl MudStr {
    fn borrow(s: &str) -> Self {
        Self {
            data: s.as_ptr(),
            len: s.len(),
        }
    }

    unsafe fn read<'a>(self) -> Result<&'a str> {
        str::from_utf8(span(self.data, self.len)?).map_err(|_| "invalid UTF-8".into())
    }
}

impl MudValue {
    unsafe fn field(&self) -> Result<Option<ScalarRef<'_>>> {
        match self.kind {
            0 => Ok(None),
            1 => Ok(Some(ScalarRef::Int(self.integer))),
            2 => Ok(Some(ScalarRef::Text(self.text.read()?))),
            _ => Err("invalid value kind".into()),
        }
    }
    unsafe fn scalar(&self) -> Result<ScalarRef<'_>> {
        self.field()?
            .ok_or_else(|| "wildcard only allowed in query patterns".into())
    }
}

impl MudRow {
    unsafe fn read(&self) -> Result<Vec<ScalarRef<'_>>> {
        span(self.values, self.len)?
            .iter()
            .map(|v| v.scalar())
            .collect()
    }
}

unsafe fn facts(data: *const MudFact, len: usize) -> Result<Vec<Fact>> {
    span(data, len)?
        .iter()
        .map(|f| {
            let fields = span(f.row.values, f.row.len)?
                .iter()
                .map(|v| {
                    Ok(match v.scalar()? {
                        ScalarRef::Int(n) => Scalar::Int(n),
                        ScalarRef::Text(s) => Scalar::Text(s.to_owned()),
                    })
                })
                .collect::<Result<_>>()?;
            Ok(Fact(f.table.read()?.to_owned(), fields))
        })
        .collect()
}

unsafe fn strings<'a>(data: *const MudStr, len: usize) -> Result<Vec<&'a str>> {
    span(data, len)?.iter().map(|s| s.read()).collect()
}

/// An independently owned result. Only the immutable view is public.
/// Pointers to cells are installed after the last potential Vec growth.
#[derive(Default)]
pub struct MudResult {
    view: MudView,
    error: String,
    rows: Vec<MudFact>,
    values: Vec<MudValue>,
    texts: Vec<String>,
    used: usize,
    offsets: Vec<usize>,
    hits: Vec<u8>,
}

impl MudResult {
    fn clear(&mut self) {
        self.view = MudView::default();
        self.error.clear();
        self.rows.clear();
        self.values.clear();
        self.offsets.clear();
        self.hits.clear();
        self.used = 0;
    }

    fn text(&mut self, s: &str) -> MudStr {
        // Each slot is written once per invocation. Moving a String when the
        // outer Vec grows leaves its UTF-8 allocation at the same address.
        if self.used == self.texts.len() {
            self.texts.push(String::new());
        }
        let slot = &mut self.texts[self.used];
        self.used += 1;
        slot.clear();
        slot.push_str(s);
        MudStr::borrow(slot)
    }

    fn push(&mut self, field: ScalarRef<'_>) {
        let v = match field {
            ScalarRef::Int(integer) => MudValue {
                kind: 1,
                integer,
                ..Default::default()
            },
            ScalarRef::Text(s) => MudValue {
                kind: 2,
                text: self.text(s),
                ..Default::default()
            },
        };
        self.values.push(v);
    }

    fn end_row(&mut self, table: &str, len: usize) {
        let table = self.text(table);
        self.rows.push(MudFact {
            table,
            row: MudRow {
                values: ptr::null(),
                len,
            },
        });
    }

    fn end_group(&mut self) {
        if self.offsets.is_empty() {
            self.offsets.push(0);
        }
        self.offsets.push(self.rows.len());
    }

    fn groups(&mut self, groups: Vec<Vec<Vec<&Scalar>>>) {
        for group in groups {
            for row in group {
                for &field in &row {
                    self.push(ScalarRef::from(field));
                }
                self.end_row("", row.len());
            }
            self.end_group();
        }
    }

    // Walk the engine's in-memory delta directly. No JSON text round trip.
    fn delta(&mut self, changes: Value) {
        for key in ["added", "removed"] {
            for fact in changes[key].as_array().unwrap() {
                let fields = fact["row"].as_array().unwrap();
                for field in fields {
                    self.push(match field {
                        Value::String(s) => ScalarRef::Text(s),
                        _ => ScalarRef::Int(field.as_i64().unwrap()),
                    });
                }
                self.end_row(fact["table"].as_str().unwrap(), fields.len());
            }
            self.end_group();
        }
    }

    fn publish(&mut self) {
        let mut cells = self.values.as_slice();
        for f in &mut self.rows {
            let (row, rest) = cells.split_at(f.row.len);
            f.row.values = row.as_ptr();
            cells = rest;
        }
        self.view = MudView {
            error: MudStr::default(),
            rows: self.rows.as_ptr(),
            row_count: self.rows.len(),
            offsets: self.offsets.as_ptr(),
            group_count: self.offsets.len().saturating_sub(1),
            hits: self.hits.as_ptr(),
            hit_count: self.hits.len(),
        };
    }

    fn run<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Option<T> {
        self.clear();
        let result = catch_unwind(AssertUnwindSafe(|| {
            let value = f(self)?;
            self.publish();
            Ok::<_, String>(value)
        }));
        match result {
            Ok(Ok(value)) => return Some(value),
            Ok(Err(e)) => self.error = e,
            Err(_) => self.error = "native engine panic".into(),
        }
        self.view = MudView {
            error: MudStr::borrow(&self.error),
            ..Default::default()
        };
        None
    }
}

#[no_mangle]
pub extern "C" fn mud_abi_version() -> u32 {
    1
}

#[no_mangle]
pub extern "C" fn mud_result_new() -> *mut MudResult {
    Box::into_raw(Box::default())
}

#[no_mangle]
pub unsafe extern "C" fn mud_result_free(out: *mut MudResult) {
    if !out.is_null() {
        drop(Box::from_raw(out));
    }
}

#[no_mangle]
pub unsafe extern "C" fn mud_result_view(out: *const MudResult) -> *const MudView {
    out.as_ref().map_or(ptr::null(), |r| &r.view)
}

#[no_mangle]
pub unsafe extern "C" fn mud_open(threads: usize, out: *mut MudResult) -> *mut Engine {
    let Some(r) = out.as_mut() else {
        return ptr::null_mut();
    };
    r.run(|_| Engine::with_threads(threads))
        .map_or(ptr::null_mut(), |e| Box::into_raw(Box::new(e)))
}

#[no_mangle]
pub unsafe extern "C" fn mud_prepare(
    engine: *const Engine,
    pattern: MudStr,
    names: *const MudStr,
    count: usize,
    out: *mut MudResult,
) -> *mut PreparedQuery {
    let Some(r) = out.as_mut() else {
        return ptr::null_mut();
    };
    r.run(|r| {
        let e = engine.as_ref().ok_or("null engine")?;
        let plan = e.prepare(pattern.read()?, &strings(names, count)?)?;
        for names in [plan.parameters(), plan.columns()] {
            for s in names {
                r.push(ScalarRef::Text(s));
            }
            r.end_row("", names.len());
        }
        r.end_group();
        Ok(plan)
    })
    .map_or(ptr::null_mut(), |q| Box::into_raw(Box::new(q)))
}

#[no_mangle]
pub unsafe extern "C" fn mud_plan_free(plan: *mut PreparedQuery) {
    if !plan.is_null() {
        drop(Box::from_raw(plan));
    }
}

// All operations share one error boundary. Even a failed call replaces
// the previous view so consumers never confuse an error with stale data.
unsafe fn call(
    engine: *mut Engine,
    out: *mut MudResult,
    f: impl FnOnce(&mut Engine, &mut MudResult) -> Result<()>,
) -> *const MudView {
    let Some(r) = out.as_mut() else {
        return ptr::null();
    };
    r.run(|r| f(engine.as_mut().ok_or("null engine")?, r));
    &r.view
}

#[no_mangle]
pub unsafe extern "C" fn mud_apply(
    engine: *mut Engine,
    lines: *const MudStr,
    count: usize,
    out: *mut MudResult,
) -> *const MudView {
    call(engine, out, |e, r| {
        r.delta(e.apply(strings(lines, count)?)?);
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn mud_apply_facts(
    engine: *mut Engine,
    add: *const MudFact,
    add_count: usize,
    remove: *const MudFact,
    remove_count: usize,
    out: *mut MudResult,
) -> *const MudView {
    call(engine, out, |e, r| {
        r.delta(e.apply_facts(facts(add, add_count)?, facts(remove, remove_count)?)?);
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn mud_contains(
    engine: *mut Engine,
    table: MudStr,
    row: MudRow,
    out: *mut MudResult,
) -> *const MudView {
    call(engine, out, |e, r| {
        r.hits
            .push(e.contains_ref(table.read()?, &row.read()?)? as u8);
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn mud_exists(
    engine: *mut Engine,
    pattern: MudStr,
    out: *mut MudResult,
) -> *const MudView {
    call(engine, out, |e, r| {
        r.hits.push(e.exists(pattern.read()?)? as u8);
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn mud_contains_many(
    engine: *mut Engine,
    table: MudStr,
    rows: *const MudRow,
    count: usize,
    out: *mut MudResult,
) -> *const MudView {
    call(engine, out, |e, r| {
        let keys = span(rows, count)?
            .iter()
            .map(|row| row.read())
            .collect::<Result<Vec<_>>>()?;
        r.hits.extend(
            e.contains_many(table.read()?, &keys)?
                .into_iter()
                .map(u8::from),
        );
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn mud_query_many(
    engine: *mut Engine,
    table: MudStr,
    rows: *const MudRow,
    count: usize,
    out: *mut MudResult,
) -> *const MudView {
    call(engine, out, |e, r| {
        let patterns = span(rows, count)?
            .iter()
            .map(|row| {
                span(row.values, row.len)?
                    .iter()
                    .map(|v| v.field())
                    .collect::<Result<Vec<_>>>()
            })
            .collect::<Result<Vec<_>>>()?;
        r.groups(e.query_many(table.read()?, &patterns)?);
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn mud_plan_query_many(
    engine: *mut Engine,
    plan: *const PreparedQuery,
    rows: *const MudRow,
    count: usize,
    out: *mut MudResult,
) -> *const MudView {
    call(engine, out, |e, r| {
        let plan = plan.as_ref().ok_or("null plan")?;
        let keys = span(rows, count)?
            .iter()
            .map(|row| row.read())
            .collect::<Result<Vec<_>>>()?;
        r.groups(plan.query_many(e, &keys)?);
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn mud_create_index(
    engine: *mut Engine,
    table: MudStr,
    columns: *const u32,
    count: usize,
    out: *mut MudResult,
) -> *const MudView {
    call(engine, out, |e, _| {
        e.create_index(
            table.read()?,
            span(columns, count)?.iter().map(|&v| v as usize).collect(),
        )
    })
}

#[no_mangle]
pub unsafe extern "C" fn mud_subscribe(
    engine: *mut Engine,
    names: *const MudStr,
    count: usize,
    out: *mut MudResult,
) -> *const MudView {
    call(engine, out, |e, _| {
        e.subscribe(
            strings(names, count)?
                .into_iter()
                .map(str::to_owned)
                .collect(),
        )
    })
}

#[no_mangle]
pub unsafe extern "C" fn mud_subscribe_all(
    engine: *mut Engine,
    out: *mut MudResult,
) -> *const MudView {
    call(engine, out, |e, _| {
        e.subscribe_all();
        Ok(())
    })
}

#[no_mangle]
pub unsafe extern "C" fn mud_save(
    engine: *mut Engine,
    file: MudStr,
    out: *mut MudResult,
) -> *const MudView {
    call(engine, out, |e, _| e.save(file.read()?))
}

#[no_mangle]
pub unsafe extern "C" fn mud_load(
    engine: *mut Engine,
    file: MudStr,
    out: *mut MudResult,
) -> *const MudView {
    call(engine, out, |e, _| e.load(file.read()?))
}

#[no_mangle]
pub unsafe extern "C" fn mud_verify(file: MudStr, out: *mut MudResult) -> *const MudView {
    let Some(r) = out.as_mut() else {
        return ptr::null();
    };
    r.run(|_| Engine::verify(file.read()?));
    &r.view
}

#[no_mangle]
pub unsafe extern "C" fn mud_threads(engine: *const Engine) -> usize {
    engine.as_ref().map_or(0, Engine::threads)
}

#[no_mangle]
pub unsafe extern "C" fn mud_in_transaction(engine: *const Engine) -> u8 {
    engine.as_ref().is_some_and(Engine::in_transaction) as u8
}
