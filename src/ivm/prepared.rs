//! Read-only join plans. Layout in a binding is inputs, outputs, then
//! constants. Even literal IDs must be resolved against the current world.
use super::*;

/// A parsed query with named input slots and lexically ordered output columns.
/// The plan owns no engine references or symbol IDs. It can be used across
/// commits, checkpoint loads, or engines with compatible relation arities.
pub struct PreparedQuery {
    body: Vec<Pattern>,
    parameters: Vec<String>,
    columns: Vec<String>,
    literals: Vec<Scalar>,
}

impl Engine {
    /// Prepare a query using existing variable names as positional inputs.
    /// Remaining named variables become tuple columns. `_` is anonymous.
    ///
    /// ```
    /// use mud::{Engine, Scalar, ScalarRef};
    /// let mut e = Engine::default();
    /// let q = e.prepare("At(p,r), Exit(r,d)", &["p"]).unwrap();
    /// e.execute("At(1,2)").unwrap();
    /// e.execute("Exit(2,3)").unwrap();
    /// assert_eq!(q.columns(), &["d", "r"]);
    /// assert_eq!(q.query(&e, &[ScalarRef::Int(1)]).unwrap(),
    ///            vec![vec![&Scalar::Int(3), &Scalar::Int(2)]]);
    /// ```
    pub fn prepare(&self, pattern: &str, parameters: &[&str]) -> Result<PreparedQuery> {
        let pattern = pattern.trim();
        let atoms = self
            .live
            .query_body(pattern.strip_prefix('?').unwrap_or(pattern))?;
        let mut outputs: Set<&str> = atoms
            .iter()
            .flat_map(|a| &a.1)
            .map(String::as_str)
            .filter(|s| *s != "_" && variable(s))
            .collect();
        for &name in parameters {
            if !outputs.remove(name) {
                return Err(format!("unknown or repeated query parameter: {name}"));
            }
        }
        let slots: Map<_, _> = parameters
            .iter()
            .chain(&outputs)
            .copied()
            .enumerate()
            .map(|(i, name)| (name, i))
            .collect();
        let mut literals = Vec::new();
        let body = atoms
            .iter()
            .map(|a| {
                let terms =
                    a.1.iter()
                        .map(|s| {
                            if s == "_" {
                                Term::Any
                            } else if let Some(&slot) = slots.get(s.as_str()) {
                                Term::Var(slot)
                            } else {
                                let slot = slots.len() + literals.len();
                                literals.push(Scalar::from_literal(s));
                                Term::Var(slot)
                            }
                        })
                        .collect();
                Pattern(a.0.clone(), terms)
            })
            .collect();
        Ok(PreparedQuery {
            body,
            parameters: parameters.iter().map(|s| (*s).to_owned()).collect(),
            columns: outputs.into_iter().map(str::to_owned).collect(),
            literals,
        })
    }
}

impl PreparedQuery {
    /// Input names in positional argument order.
    pub fn parameters(&self) -> &[String] {
        &self.parameters
    }

    /// Output names in tuple order.
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    fn check_width(&self, n: usize) -> Result<()> {
        if n != self.parameters.len() {
            return Err(format!(
                "prepared query expects {} parameters, got {n}",
                self.parameters.len()
            ));
        }
        Ok(())
    }

    // Validate every arity even if an earlier predicate or literal is missing.
    // No read grows the symbol dictionary or creates a table.
    fn seed(&self, store: &Store) -> Result<Option<Binding>> {
        let mut missing = false;
        for atom in &self.body {
            store.check_arity(&atom.0, atom.1.len())?;
            missing |= !store.tables.contains_key(&atom.0);
        }
        if missing {
            return Ok(None);
        }
        let named = self.parameters.len() + self.columns.len();
        let mut binding = vec![None; named + self.literals.len()];
        for (slot, field) in binding[named..].iter_mut().zip(&self.literals) {
            let Some(id) = store.dict.lookup(field) else {
                return Ok(None);
            };
            *slot = Some(id);
        }
        Ok(Some(binding))
    }

    /// Run once on committed data. A successful fully bound query returns
    /// one empty row. Unknown predicates and missing values give no rows.
    pub fn query<'a>(
        &self,
        engine: &'a Engine,
        values: &[ScalarRef<'_>],
    ) -> Result<Vec<Vec<&'a Scalar>>> {
        self.check_width(values.len())?;
        let Some(seed) = self.seed(&engine.live)? else {
            return Ok(vec![]);
        };
        Ok(self.run(&engine.live, seed, values))
    }

    /// Run one indexed join per parameter tuple, preserving input order,
    /// duplicate inputs, and empty result groups. Check widths before execution.
    pub fn query_many<'a>(
        &self,
        engine: &'a Engine,
        rows: &[Vec<ScalarRef<'_>>],
    ) -> Result<Vec<Vec<Vec<&'a Scalar>>>> {
        for row in rows {
            self.check_width(row.len())?;
        }
        let Some(seed) = self.seed(&engine.live)? else {
            return Ok(vec![vec![]; rows.len()]);
        };
        Ok(rows
            .iter()
            .map(|values| self.run(&engine.live, seed.clone(), values))
            .collect())
    }

    fn run<'a>(
        &self,
        store: &'a Store,
        mut seed: Binding,
        values: &[ScalarRef<'_>],
    ) -> Vec<Vec<&'a Scalar>> {
        for (slot, value) in seed.iter_mut().zip(values) {
            let Some(id) = store.dict.lookup(value) else {
                return vec![];
            };
            *slot = Some(id);
        }
        if self.columns.is_empty() {
            return if store.visit(&self.body, Walk::Query, seed, &mut (), |_| true) {
                vec![vec![]]
            } else {
                vec![]
            };
        }
        let start = values.len();
        let mut rows = Vec::<Row>::new();
        store.visit(&self.body, Walk::Query, seed, &mut (), |binding| {
            rows.push(
                binding[start..start + self.columns.len()]
                    .iter()
                    .map(|v| v.expect("bound query variable"))
                    .collect(),
            );
            false
        });
        // Keep the same distinct and canonical ordering as ad hoc queries.
        let dict = &store.dict;
        rows.sort_unstable_by(|a, b| {
            a.iter()
                .map(|&id| dict.literal(id))
                .cmp(b.iter().map(|&id| dict.literal(id)))
        });
        rows.dedup();
        rows.into_iter()
            .map(|row| row.iter().map(|&id| dict.scalar(id)).collect())
            .collect()
    }
}
