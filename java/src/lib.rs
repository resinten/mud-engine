//! JNI adapter for the Java API. Engine state, indexing and transactions
//! live entirely in the same Rust crate used by the Python extension.
mod wire;
use jni::{
    objects::{JByteBuffer, JClass, JString},
    sys::{jboolean, jbyteArray, jint, jlong},
    JNIEnv,
};
use mud::{Engine, PreparedQuery, ScalarRef};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, LazyLock, Mutex};
use wire::{Input, Output};

type Result<T> = std::result::Result<T, String>;

#[derive(Default)]
struct Registry {
    next: i64,
    worlds: HashMap<i64, Arc<Mutex<World>>>,
}

// Never treat a Java long as a pointer. The registry lock only covers handle
// lookup, insertion and removal. Independent worlds can execute concurrently.
static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Default::default);

#[derive(Default)]
struct World {
    engine: Engine,
    reply: Output,
    next: i64,
    plans: HashMap<i64, PreparedQuery>,
}

fn apply(engine: &mut Engine, commands: Vec<&str>) -> Result<Value> {
    if engine.in_transaction() {
        return Err("apply requires no open transaction".into());
    }
    engine.execute("begin")?;
    for line in commands {
        let line = line.trim();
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
            engine.execute("rollback")?;
            return Err("apply accepts only fact and rule changes".into());
        }
        // execute cancels the transaction on a parse or validation error.
        engine.execute(line)?;
    }
    engine.execute("commit")
}

impl World {
    fn request(&mut self, op: &str, mut input: Input<'_>, out: &mut Output) -> Result<()> {
        let e = &mut self.engine;
        match op {
            "execute" => out.value(&e.execute(input.text()?)?)?,
            "apply" => out.value(&apply(e, input.list(Input::text)?)?)?,
            "applyFacts" => {
                out.value(&e.apply_facts(input.list(Input::fact)?, input.list(Input::fact)?)?)?
            }
            "containsMany" => {
                let hits = e.contains_many(input.text()?, &input.list(Input::row)?)?;
                out.0.extend(hits.into_iter().map(u8::from));
            }
            "queryMany" => {
                let results =
                    e.query_many(input.text()?, &input.list(|i| i.list(Input::field))?)?;
                out.array(results.len())?;
                for rows in results {
                    out.rows(rows)?;
                }
            }
            "prepare" => {
                let plan = e.prepare(input.text()?, &input.list(Input::text)?)?;
                self.next = self.next.checked_add(1).ok_or("plan IDs exhausted")?;
                out.value(&json!({"id": self.next, "columns":plan.columns()}))?;
                self.plans.insert(self.next, plan);
            }
            "plan" | "planMany" => {
                let plan = self
                    .plans
                    .get(&input.long()?)
                    .ok_or("prepared query closed")?;
                if op == "plan" {
                    out.rows(plan.query(e, &input.row()?)?)?;
                } else {
                    let groups = plan.query_many(e, &input.list(Input::row)?)?;
                    out.array(groups.len())?;
                    for rows in groups {
                        out.rows(rows)?;
                    }
                }
            }
            "releasePlan" => {
                self.plans.remove(&input.long()?);
            }
            "createIndex" => e.create_index(input.text()?, input.list(Input::unsigned)?)?,
            "subscribe" => e.subscribe(input.list(|i| Ok(i.text()?.to_owned()))?)?,
            "subscribeAll" => e.subscribe_all(),
            "exists" => out.boolean(e.exists(input.text()?)?),
            "inTransaction" => out.boolean(e.in_transaction()),
            "save" => e.save(input.text()?)?,
            "load" => e.load(input.text()?)?,
            "setProfiling" => e.set_profiling(input.unsigned()? != 0)?,
            "profiling" => out.boolean(e.profiling()),
            "lastProfile" => out.value(&e.last_profile().unwrap_or(Value::Null))?,
            "resetProfile" => e.reset_profile(),
            _ => return Err("unknown JNI operation".into()),
        }
        Ok(())
    }
}

// Contain panics at every JNI boundary. A poisoned world rejects future
// operations but its handle can still be released.
fn boundary<T: Default>(mut env: JNIEnv<'_>, run: impl FnOnce(&mut JNIEnv<'_>) -> Result<T>) -> T {
    match catch_unwind(AssertUnwindSafe(|| run(&mut env))) {
        Ok(Ok(v)) => v,
        error => {
            if !env.exception_check().unwrap_or(true) {
                let message = match error {
                    Ok(Err(message)) => message,
                    _ => "native engine panic".into(),
                };
                let _ = env.throw_new("com/hackberrygroup/mud/Engine$EngineException", message);
            }
            T::default()
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_com_hackberrygroup_mud_Engine_create(
    env: JNIEnv,
    _: JClass,
    threads: jint,
) -> jlong {
    boundary(env, |_| {
        let engine =
            Engine::with_threads(threads.try_into().map_err(|_| "negative thread count")?)?;
        let world = Arc::new(Mutex::new(World {
            engine,
            ..World::default()
        }));
        let mut reg = REGISTRY.lock().map_err(|_| "registry unavailable")?;
        let id = reg.next.checked_add(1).ok_or("engine IDs exhausted")?;
        reg.next = id;
        reg.worlds.insert(id, world);
        Ok(id)
    })
}

#[no_mangle]
pub extern "system" fn Java_com_hackberrygroup_mud_Engine_destroy(
    env: JNIEnv,
    _: JClass,
    id: jlong,
) {
    boundary(env, |_| {
        let removed = REGISTRY
            .lock()
            .map_err(|_| "registry unavailable")?
            .worlds
            .remove(&id);
        drop(removed);
        Ok(())
    })
}

fn world(id: jlong) -> Result<Arc<Mutex<World>>> {
    REGISTRY
        .lock()
        .map_err(|_| "registry unavailable")?
        .worlds
        .get(&id)
        .cloned()
        .ok_or("engine closed".into())
}

fn with_input<T>(
    env: &JNIEnv,
    buffer: &JByteBuffer,
    length: jint,
    read: impl FnOnce(Input<'_>) -> Result<T>,
) -> Result<T> {
    let capacity = env
        .get_direct_buffer_capacity(buffer)
        .map_err(|e| e.to_string())?;
    if length < 0 || length as usize > capacity {
        return Err("invalid JNI request length".into());
    }
    let ptr = env
        .get_direct_buffer_address(buffer)
        .map_err(|e| e.to_string())?;
    // SAFETY: the JNI local reference keeps this direct allocation alive.
    // Engine leases it exclusively through the synchronous call. Only the
    // initialized prefix is read and no borrow can escape the callback.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, length as usize) };
    read(Input(bytes))
}

// A null string selects the accompanying integer. Java rejects null fields.
// Decode modified UTF-8 strictly: NUL and supplementary characters have
// special encodings, and an unpaired surrogate must never become U+FFFD.
fn java_text<'a>(s: &'a jni::strings::JavaStr<'_, '_, '_>) -> Result<std::borrow::Cow<'a, str>> {
    cesu8::from_java_cesu8(s.to_bytes()).map_err(|_| "unpaired UTF-16 surrogate".into())
}

#[no_mangle]
pub extern "system" fn Java_com_hackberrygroup_mud_Engine_containsSmall(
    env: JNIEnv,
    _: JClass,
    id: jlong,
    table: JString,
    a: JString,
    x: jlong,
    b: JString,
    y: jlong,
    count: jint,
) -> jboolean {
    boundary(env, |env| {
        if !(1..=2).contains(&count) {
            return Err("expected one or two fields".into());
        }
        // SAFETY: the private native method declares all three arguments as
        // java.lang.String. The JVM enforces that signature before entering.
        let get = |s| unsafe { env.get_string_unchecked(s) }.map_err(|e| e.to_string());
        let name = get(&table)?;
        let name = java_text(&name)?;
        let first = (!a.is_null()).then(|| get(&a)).transpose()?;
        let second = (!b.is_null()).then(|| get(&b)).transpose()?;
        let first = first.as_ref().map(java_text).transpose()?;
        let second = second.as_ref().map(java_text).transpose()?;
        let fields = [
            first.as_deref().map_or(ScalarRef::Int(x), ScalarRef::Text),
            second.as_deref().map_or(ScalarRef::Int(y), ScalarRef::Text),
        ];
        let world = world(id)?;
        let guard = world.lock().map_err(|_| "engine unavailable")?;
        Ok(guard
            .engine
            .contains_ref(&name, &fields[..count as usize])?
            .into())
    })
}

#[no_mangle]
pub extern "system" fn Java_com_hackberrygroup_mud_Engine_containsDirect(
    env: JNIEnv,
    _: JClass,
    id: jlong,
    key: JByteBuffer,
    length: jint,
) -> jboolean {
    boundary(env, |env| {
        let world = world(id)?;
        let guard = world.lock().map_err(|_| "engine unavailable")?;
        with_input(env, &key, length, |mut input| {
            let table = input.text()?;
            let fields = input.row()?;
            Ok(guard.engine.contains_ref(table, &fields)?.into())
        })
    })
}

#[no_mangle]
pub extern "system" fn Java_com_hackberrygroup_mud_Engine_invokeDirect(
    env: JNIEnv,
    _: JClass,
    id: jlong,
    payload: JByteBuffer,
    length: jint,
) -> jbyteArray {
    boundary(env, |env| {
        with_input(env, &payload, length, |mut input| {
            let op = input.text()?;
            if id == 0 && op == "verify" {
                Engine::verify(input.text()?)?;
                return Ok(std::ptr::null_mut());
            }
            let world = world(id)?;
            let mut guard = world.lock().map_err(|_| "engine unavailable")?;
            let mut out = std::mem::take(&mut guard.reply);
            guard.request(op, input, &mut out)?;
            if out.0.len() > jint::MAX as usize {
                return Err("JNI result too large".into());
            }
            // Java owns its copy and can decode after releasing the engine lock.
            let result = env
                .byte_array_from_slice(&out.0)
                .map_err(|e| e.to_string())?;
            if out.0.capacity() <= 1 << 20 {
                out.0.clear();
                guard.reply = out;
            }
            Ok(result.into_raw())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_batch_never_commits_a_prefix() {
        let mut world = World::default();
        // One nullary fact followed by a missing removal list.
        let data = [0, 0, 0, 1, 0, 0, 0, 1, b'A', 0, 0, 0, 0];
        for size in 0..=data.len() {
            assert!(world
                .request("applyFacts", Input(&data[..size]), &mut Output::default())
                .is_err());
            assert!(!world.engine.exists("A()").unwrap());
        }
    }

    #[test]
    fn invalid_lengths_and_strings_are_errors() {
        assert!(Input(&[127, 255, 255, 255]).list(Input::row).is_err());
        assert!(Input(&[0, 0, 0, 1, 255]).text().is_err());
        assert!(Input(&[255, 255, 255, 255]).field().is_err());
    }
}
