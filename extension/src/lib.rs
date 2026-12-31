mod values;
use godot::prelude::*;
use values::{convert, finish};

struct MudExtension;

#[gdextension]
unsafe impl ExtensionLibrary for MudExtension {}

#[derive(GodotClass)]
#[class(init, base=RefCounted)]
struct MudEngine {
    engine: mud::Engine,
    error: GString,
}

#[godot_api]
impl MudEngine {
    #[func]
    fn execute(&mut self, command: GString) -> GString {
        self.error = GString::new();
        GString::from(self.engine.respond(&command.to_string()).as_str())
    }
    #[cfg(feature = "debug-server")]
    #[func]
    fn start_debug(&mut self) -> GString {
        match self.engine.start_debug() {
            Ok(info) => GString::from(info.to_string().as_str()),
            Err(msg) => {
                godot_error!("{msg}");
                GString::new()
            }
        }
    }
    #[cfg(feature = "debug-server")]
    #[func]
    fn poll_debug(&mut self) -> GString {
        self.engine
            .poll_debug()
            .map(|d| GString::from(d.to_string().as_str()))
            .unwrap_or_default()
    }
    #[cfg(feature = "debug-server")]
    #[func]
    fn stop_debug(&mut self) {
        self.engine.stop_debug()
    }

    #[func]
    fn with_threads(count: i64) -> Option<Gd<Self>> {
        match mud::Engine::with_threads(count.try_into().unwrap_or(0)) {
            Ok(engine) => Some(Gd::from_object(Self {
                engine,
                error: GString::new(),
            })),
            Err(message) => {
                godot_error!("{message}");
                None
            }
        }
    }

    #[func]
    fn last_error(&self) -> GString {
        self.error.clone()
    }

    #[func]
    fn threads(&self) -> i64 {
        self.engine.threads() as i64
    }

    #[func]
    fn in_transaction(&self) -> bool {
        self.engine.in_transaction()
    }

    #[func]
    fn execute_native(&mut self, command: GString) -> Variant {
        let result = self.engine.execute(&command.to_string());
        finish(&mut self.error, result.map(convert))
    }

    #[func]
    fn apply(&mut self, changes: Variant) -> Variant {
        let result = values::strings(&changes).and_then(|lines| self.engine.apply(lines));
        finish(&mut self.error, result.map(convert))
    }

    #[func]
    fn apply_facts(&mut self, add: Variant, remove: Variant) -> Variant {
        let result = values::facts(&add)
            .and_then(|add| self.engine.apply_facts(add, values::facts(&remove)?));
        finish(&mut self.error, result.map(convert))
    }

    #[func]
    fn contains(&mut self, table: GString, fields: Variant) -> Variant {
        let result =
            values::row(&fields).and_then(|row| self.engine.contains(&table.to_string(), &row));
        finish(&mut self.error, result)
    }

    #[func]
    fn contains_many(&mut self, table: GString, rows: Variant) -> Variant {
        let result = values::batch(&rows, |keys| {
            self.engine
                .contains_many(&table.to_string(), keys)
                .map(|hits| {
                    hits.into_iter()
                        .map(|v| v.to_variant())
                        .collect::<VariantArray>()
                })
        });
        finish(&mut self.error, result)
    }

    #[func]
    fn query_many(&mut self, table: GString, patterns: Variant) -> Variant {
        finish(
            &mut self.error,
            values::project(&self.engine, &table.to_string(), &patterns),
        )
    }

    #[func]
    fn query(&mut self, pattern: GString) -> Variant {
        let text = pattern.to_string();
        let text = text.trim();
        self.select(
            format!("?{}", text.strip_prefix('?').unwrap_or(text)),
            "rows",
        )
    }

    #[func]
    fn exists(&mut self, pattern: GString) -> Variant {
        finish(&mut self.error, self.engine.exists(&pattern.to_string()))
    }

    fn select(&mut self, command: String, field: &str) -> Variant {
        let result = self
            .engine
            .execute(&command)
            .map(|mut reply| convert(reply[field].take()));
        finish(&mut self.error, result)
    }

    #[func]
    fn tables(&mut self, prefix: GString) -> Variant {
        self.select(format!("tables {prefix}"), "tables")
    }

    #[func]
    fn rules(&mut self, prefix: GString) -> Variant {
        self.select(format!("rules {prefix}"), "rules")
    }

    #[func]
    fn create_index(&mut self, table: GString, columns: Variant) -> Variant {
        let result =
            values::columns(&columns).and_then(|c| self.engine.create_index(&table.to_string(), c));
        finish(&mut self.error, result.map(|_| true))
    }

    #[func]
    fn subscribe(&mut self, tables: Variant) -> Variant {
        let result = values::strings(&tables).and_then(|names| self.engine.subscribe(names));
        finish(&mut self.error, result.map(|_| true))
    }

    #[func]
    fn subscribe_all(&mut self) {
        self.error = GString::new();
        self.engine.subscribe_all();
    }

    #[func(gd_self)]
    fn prepare(mut this: Gd<Self>, pattern: GString, parameters: Variant) -> Variant {
        let result = values::strings(&parameters)
            .and_then(|names| {
                let inputs = names.iter().map(String::as_str).collect::<Vec<_>>();
                this.bind().engine.prepare(&pattern.to_string(), &inputs)
            })
            .map(|plan| {
                Gd::from_object(MudPreparedQuery {
                    owner: this.clone(),
                    plan,
                    error: GString::new(),
                })
            });
        finish(&mut this.bind_mut().error, result)
    }

    #[func]
    fn save(&mut self, file: GString) -> Variant {
        let result = values::path(file).and_then(|path| self.engine.save(path));
        finish(&mut self.error, result.map(|_| true))
    }

    #[func]
    fn load(&mut self, file: GString) -> Variant {
        let result = values::path(file).and_then(|path| self.engine.load(path));
        finish(&mut self.error, result.map(|_| true))
    }

    #[func]
    fn verify(&mut self, file: GString) -> Variant {
        let result = values::path(file).and_then(mud::Engine::verify);
        finish(&mut self.error, result.map(|_| true))
    }

    #[func]
    fn compact(&mut self) -> Variant {
        let result = self.engine.compact().map(|r| {
            dict! {
                "symbols_before": r.symbols_before as i64,
                "symbols_after": r.symbols_after as i64,
                "reclaimed": r.reclaimed() as i64,
            }
        });
        finish(&mut self.error, result)
    }

    #[func]
    fn profiling(&self) -> bool {
        self.engine.profiling()
    }

    #[func]
    fn set_profiling(&mut self, enabled: bool) -> Variant {
        finish(
            &mut self.error,
            self.engine.set_profiling(enabled).map(|_| true),
        )
    }

    #[func]
    fn last_profile(&self) -> Variant {
        self.engine
            .last_profile()
            .map(convert)
            .unwrap_or_else(Variant::nil)
    }

    #[func]
    fn reset_profile(&mut self) {
        self.error = GString::new();
        self.engine.reset_profile();
    }
}

// The plan holds its originating world alive. It never caches a borrow of
// mutable engine state, dictionary IDs, or a snapshot of query results.
#[derive(GodotClass)]
#[class(no_init, base=RefCounted)]
struct MudPreparedQuery {
    owner: Gd<MudEngine>,
    plan: mud::PreparedQuery,
    error: GString,
}

#[godot_api]
impl MudPreparedQuery {
    #[func]
    fn last_error(&self) -> GString {
        self.error.clone()
    }

    #[func]
    fn parameters(&self) -> VariantArray {
        self.plan
            .parameters()
            .iter()
            .map(|s| s.to_variant())
            .collect()
    }

    #[func]
    fn columns(&self) -> VariantArray {
        self.plan.columns().iter().map(|s| s.to_variant()).collect()
    }

    #[func]
    fn query(&mut self, fields: Variant) -> Variant {
        let result = values::row(&fields).and_then(|row| {
            let key = row.iter().map(mud::ScalarRef::from).collect::<Vec<_>>();
            self.plan
                .query(&self.owner.bind().engine, &key)
                .map(values::rows)
        });
        finish(&mut self.error, result)
    }

    #[func]
    fn query_many(&mut self, rows: Variant) -> Variant {
        let result = values::batch(&rows, |keys| {
            self.plan
                .query_many(&self.owner.bind().engine, keys)
                .map(values::groups)
        });
        finish(&mut self.error, result)
    }
}
