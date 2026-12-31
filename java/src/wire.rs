//! Private, in-process wire format shared with Wire.java. A batch uses one
//! direct request and a JVM-owned reply. No JNI local references per row or value.
//! Lengths are big-endian i32. Nonnegative scalar tags are UTF-8 byte counts.
use crate::Result;
use mud::{Fact, Scalar, ScalarRef};
use serde_json::Value;

const INT: i32 = -1;
const NULL: i32 = -2;
const ARRAY: i32 = -3;
const OBJECT: i32 = -4;
const FALSE: i32 = -5;
const TRUE: i32 = -6;

pub struct Input<'a>(pub &'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (bytes, rest) = self.0.split_at_checked(n).ok_or("short JNI input")?;
        self.0 = rest;
        Ok(bytes)
    }

    fn int(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn long(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    pub fn unsigned(&mut self) -> Result<usize> {
        self.int()?
            .try_into()
            .map_err(|_| "negative argument".into())
    }

    fn utf8(&mut self, n: usize) -> Result<&'a str> {
        std::str::from_utf8(self.take(n)?).map_err(|_| "invalid UTF-8".into())
    }

    pub fn text(&mut self) -> Result<&'a str> {
        let n = self.unsigned()?;
        self.utf8(n)
    }

    pub fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        let n = self.unsigned()?;
        // Every request element has at least a length, tag or column index.
        if n > self.0.len() / 4 {
            return Err("invalid JNI element count".into());
        }
        (0..n).map(|_| item(self)).collect()
    }

    pub fn field(&mut self) -> Result<Option<ScalarRef<'a>>> {
        match self.int()? {
            NULL => Ok(None),
            INT => Ok(Some(ScalarRef::Int(self.long()?))),
            n if n >= 0 => Ok(Some(ScalarRef::Text(self.utf8(n as usize)?))),
            _ => Err("invalid scalar tag".into()),
        }
    }

    pub fn row(&mut self) -> Result<Vec<ScalarRef<'a>>> {
        self.list(|r| {
            r.field()?
                .ok_or_else(|| "null is only valid in queryMany patterns".into())
        })
    }

    pub fn values(&mut self) -> Result<Vec<Scalar>> {
        self.list(|r| match r.field()? {
            Some(ScalarRef::Int(x)) => Ok(Scalar::Int(x)),
            Some(ScalarRef::Text(x)) => Ok(Scalar::Text(x.to_owned())),
            None => Err("null fact value".into()),
        })
    }

    pub fn fact(&mut self) -> Result<Fact> {
        Ok(Fact(self.text()?.to_owned(), self.values()?))
    }
}

#[derive(Default)]
pub struct Output(pub Vec<u8>);
impl Output {
    fn int(&mut self, n: i32) {
        self.0.extend(n.to_be_bytes());
    }

    fn len(&mut self, n: usize) -> Result<()> {
        self.int(n.try_into().map_err(|_| "JNI result too large")?);
        Ok(())
    }

    fn text(&mut self, s: &str) -> Result<()> {
        self.len(s.len())?;
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }

    fn long(&mut self, n: i64) {
        self.int(INT);
        self.0.extend(n.to_be_bytes());
    }

    pub fn array(&mut self, n: usize) -> Result<()> {
        self.int(ARRAY);
        self.len(n)
    }

    pub fn boolean(&mut self, b: bool) {
        self.int(if b { TRUE } else { FALSE });
    }

    pub fn rows(&mut self, rows: Vec<Vec<&Scalar>>) -> Result<()> {
        self.array(rows.len())?;
        for row in rows {
            self.array(row.len())?;
            for field in row {
                match field {
                    Scalar::Text(s) => self.text(s)?,
                    Scalar::Int(i) => self.long(*i),
                }
            }
        }
        Ok(())
    }

    pub fn value(&mut self, value: &Value) -> Result<()> {
        match value {
            Value::Null => self.int(NULL),
            Value::Bool(b) => self.boolean(*b),
            Value::Number(n) => self.long(n.as_i64().ok_or("expected signed 64-bit integer")?),
            Value::String(s) => self.text(s)?,
            Value::Array(items) => {
                self.array(items.len())?;
                for item in items {
                    self.value(item)?;
                }
            }
            Value::Object(object) => {
                self.int(OBJECT);
                self.len(object.len())?;
                for (key, item) in object {
                    self.text(key)?;
                    self.value(item)?;
                }
            }
        }
        Ok(())
    }
}
