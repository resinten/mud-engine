//! JNI adapter for the Java API. Engine state, indexing and transactions
//! live entirely in the same Rust crate used by the Python extension.
mod wire;
use jni::{
    objects::{JByteArray, JClass},
    sys::{jbyteArray, jint, jlong},
    JNIEnv,
};
use mud::{Engine, PreparedQuery};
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
    fn request(&mut self, op: &str, mut input: Input<'_>) -> Result<Vec<u8>> {
        let mut out = Output::default();
        let e = &mut self.engine;
        match op {
            "execute" => out.value(&e.execute(input.text()?)?)?,
            "apply" => out.value(&apply(e, input.list(Input::text)?)?)?,
            "applyFacts" => {
                out.value(&e.apply_facts(input.list(Input::fact)?, input.list(Input::fact)?)?)?
            }
            "contains" => out.boolean(e.contains(input.text()?, &input.values()?)?),
            "containsMany" => {
                let hits = e.contains_many(input.text()?, &input.list(Input::row)?)?;
                return Ok(hits.into_iter().map(u8::from).collect());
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
        Ok(out.0)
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

#[no_mangle]
pub extern "system" fn Java_com_hackberrygroup_mud_Engine_invoke(
    env: JNIEnv,
    _: JClass,
    id: jlong,
    payload: JByteArray,
) -> jbyteArray {
    boundary(env, |env| {
        let bytes = env
            .convert_byte_array(&payload)
            .map_err(|e| e.to_string())?;
        let mut input = Input(&bytes);
        let op = input.text()?;
        let reply = if id == 0 && op == "verify" {
            Engine::verify(input.text()?)?;
            Vec::new()
        } else {
            let world = REGISTRY
                .lock()
                .map_err(|_| "registry unavailable")?
                .worlds
                .get(&id)
                .cloned()
                .ok_or("engine closed")?;
            let mut guard = world.lock().map_err(|_| "engine unavailable")?;
            guard.request(op, input)?
        };
        if reply.len() > jint::MAX as usize {
            return Err("JNI result too large".into());
        }
        Ok(env
            .byte_array_from_slice(&reply)
            .map_err(|e| e.to_string())?
            .into_raw())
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
            assert!(world.request("applyFacts", Input(&data[..size])).is_err());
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
