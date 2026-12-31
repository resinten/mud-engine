package com.hackberrygroup.mud;

import java.lang.ref.Cleaner;
import java.lang.ref.Reference;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.Map;
import java.util.Objects;

/**
 * One embedded Rust world. Use try-with-resources and serialize access to a
 * transaction. Integer results are Long, including when the input was Integer.
 */
public final class Engine implements AutoCloseable {
    static { System.loadLibrary("mud_java"); }

    private static native long create(int threads);
    private static native void destroy(long id);
    private static native byte[] invoke(long id, byte[] request);

    public static final class EngineException extends IllegalArgumentException {
        private static final long serialVersionUID = 1L;
        public EngineException(String message) { super(message); }
    }

    public record Fact(String table, List<Object> row) {
        public Fact {
            Objects.requireNonNull(table);
            // Canonicalize input numbers so a returned fact compares equal
            // to an assertion constructed with ordinary Java integer literals.
            List<Object> values = new ArrayList<>(row.size());
            for (Object field : row) {
                if (field instanceof Long || field instanceof String) values.add(field);
                else if (field instanceof Integer || field instanceof Short || field instanceof Byte) {
                    values.add(((Number) field).longValue());
                } else throw new IllegalArgumentException("expected a string or signed integer");
            }
            row = List.copyOf(values);
        }
    }

    public record Delta(List<Fact> added, List<Fact> removed) {}

    public static Fact fact(String table, Object... fields) {
        return new Fact(table, Arrays.asList(fields));
    }

    /** Unlike List.of, this accepts null for unbound query columns. */
    public static List<Object> row(Object... fields) {
        return Collections.unmodifiableList(Arrays.asList(fields.clone()));
    }

    private static final Cleaner CLEANER = Cleaner.create();

    private static final class State implements Runnable {
        private long id;

        State(int threads) { id = create(threads); }

        synchronized byte[] call(Wire input) {
            if (id == 0) throw new IllegalStateException("engine closed");
            return invoke(id, input.bytes());
        }

        synchronized void release(long plan) {
            if (id != 0) invoke(id, new Wire("releasePlan").id(plan).bytes());
        }

        @Override public synchronized void run() {
            if (id != 0) {
                destroy(id);
                id = 0;
            }
        }
    }

    private final State state;
    private final Cleaner.Cleanable cleanable;
    private final int threads;

    public Engine() { this(1); }

    public Engine(int threads) {
        this.threads = threads;
        state = new State(threads);
        cleanable = CLEANER.register(this, state);
    }

    @Override public void close() { cleanable.clean(); }

    private byte[] send(Wire input) {
        try {
            return state.call(input);
        } finally {
            Reference.reachabilityFence(this);
        }
    }

    private <T> T call(Wire input) { return Wire.decode(send(input)); }

    public int threads() { return threads; }
    public boolean inTransaction() { return call(new Wire("inTransaction")); }

    /** Execute one CLI command. Command errors cancel an open transaction. */
    public Map<String, Object> execute(String command) {
        return call(new Wire("execute").text(command));
    }

    @SuppressWarnings("unchecked")
    private static List<Fact> changes(Object values) {
        return ((List<Map<String, Object>>) values).stream()
            .map(item -> new Fact((String) item.get("table"), (List<Object>) item.get("row")))
            .toList();
    }

    private Delta commit(Wire request) {
        Map<String, Object> result = call(request);
        return new Delta(changes(result.get("added")), changes(result.get("removed")));
    }

    public Delta apply(List<String> changes) {
        return commit(new Wire("apply").strings(changes));
    }

    /** Atomically apply removals followed by additions. */
    public Delta applyFacts(List<Fact> add, List<Fact> remove) {
        return commit(new Wire("applyFacts").facts(add).facts(remove));
    }

    public Delta applyFacts(List<Fact> add) { return applyFacts(add, List.of()); }

    public boolean contains(String table, Object... values) {
        return call(new Wire("contains").text(table).row(Arrays.asList(values)));
    }

    public boolean[] containsMany(String table, List<? extends List<?>> rows) {
        byte[] hits = send(new Wire("containsMany").text(table).rows(rows));
        boolean[] result = new boolean[hits.length];
        for (int i = 0; i < hits.length; i++) result[i] = hits[i] != 0;
        return result;
    }

    /** One group per input. Each null projects a column, in table order. */
    public List<List<List<Object>>> queryMany(String table, List<? extends List<?>> patterns) {
        return call(new Wire("queryMany").text(table).rows(patterns));
    }

    public void createIndex(String table, int... columns) {
        Wire request = new Wire("createIndex").text(table).number(columns.length);
        for (int column : columns) request.number(column);
        send(request);
    }

    public void subscribe(String... tables) {
        send(new Wire("subscribe").strings(Arrays.asList(tables)));
    }

    public void subscribeAll() { send(new Wire("subscribeAll")); }

    public boolean exists(String pattern) { return call(new Wire("exists").text(pattern)); }

    @SuppressWarnings("unchecked")
    public List<Map<String, Object>> query(String pattern) {
        String line = pattern.strip();
        return (List<Map<String, Object>>) execute(line.startsWith("?") ? line : "?" + line).get("rows");
    }

    @SuppressWarnings("unchecked")
    public List<Map<String, Object>> tables(String prefix) {
        return (List<Map<String, Object>>) execute("tables " + prefix).get("tables");
    }

    @SuppressWarnings("unchecked")
    public List<String> rules(String prefix) {
        return (List<String>) execute("rules " + prefix).get("rules");
    }

    public List<Map<String, Object>> tables() { return tables(""); }
    public List<String> rules() { return rules(""); }

    public void save(Path path) { send(new Wire("save").text(path.toString())); }
    public void load(Path path) { send(new Wire("load").text(path.toString())); }
    public static void verify(Path path) { invoke(0, new Wire("verify").text(path.toString()).bytes()); }

    public Map<String, Object> compact() { return execute("compact"); }
    public void setProfiling(boolean enabled) { send(new Wire("setProfiling").number(enabled ? 1 : 0)); }
    public boolean profiling() { return call(new Wire("profiling")); }
    public Map<String, Object> lastProfile() { return call(new Wire("lastProfile")); }
    public void resetProfile() { send(new Wire("resetProfile")); }

    @SuppressWarnings("unchecked")
    public PreparedQuery prepare(String pattern, String... parameters) {
        List<String> names = List.of(parameters);
        Map<String, Object> plan = call(new Wire("prepare").text(pattern).strings(names));
        return new PreparedQuery((long) plan.get("id"), names, (List<String>) plan.get("columns"));
    }

    /** Tied to this engine. Closing the engine also frees all its plans. */
    public final class PreparedQuery implements AutoCloseable {
        private long id;
        private final List<String> parameters;
        private final List<String> columns;

        private PreparedQuery(long id, List<String> parameters, List<String> columns) {
            this.id = id;
            this.parameters = parameters;
            this.columns = List.copyOf(columns);
        }

        public List<String> parameters() { return parameters; }
        public List<String> columns() { return columns; }

        private Wire request(String op) {
            if (id == 0) throw new IllegalStateException("prepared query closed");
            return new Wire(op).id(id);
        }

        public synchronized List<List<Object>> query(Object... values) {
            return call(request("plan").row(Arrays.asList(values)));
        }

        public synchronized List<List<List<Object>>> queryMany(List<? extends List<?>> inputs) {
            return call(request("planMany").rows(inputs));
        }

        @Override public synchronized void close() {
            if (id != 0) {
                state.release(id);
                id = 0;
            }
        }
    }
}
