package com.hackberrygroup.mud;

import java.lang.ref.Cleaner;
import java.lang.ref.Reference;
import java.nio.ByteBuffer;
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
    private static native byte[] invokeDirect(long id, ByteBuffer request, int length);
    private static native boolean containsSmall(long id, String table, String a, long x,
                                                String b, long y, int count);
    private static native boolean containsDirect(long id, ByteBuffer key, int length);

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

        // Lease the buffer before iterating caller-provided collections. A
        // concurrent or reentrant call must not overwrite a partial request.
        private Wire spare;

        synchronized Wire take() {
            if (id == 0) throw new IllegalStateException("engine closed");
            Wire wire = spare;
            spare = null;
            return wire == null ? new Wire() : wire;
        }

        synchronized byte[] call(Wire input) {
            if (id == 0) throw new IllegalStateException("engine closed");
            try {
                return invokeDirect(id, input.data(), input.data().position());
            } finally {
                if (input.reset()) spare = input;
            }
        }

        synchronized boolean contains(String table, Object[] fields) {
            if (id == 0) throw new IllegalStateException("engine closed");
            if (fields.length == 1 || fields.length == 2) {
                Object first = fields[0];
                Object second = fields.length == 2 ? fields[1] : null;
                String a = first instanceof String s ? s : null;
                String b = second instanceof String s ? s : null;
                long x = a == null ? Wire.integer(first) : 0;
                long y = fields.length == 2 && b == null ? Wire.integer(second) : 0;
                return containsSmall(id, Objects.requireNonNull(table), a, x, b, y, fields.length);
            }
            Wire input = take();
            try {
                ByteBuffer key = input.key(table, fields).data();
                return containsDirect(id, key, key.position());
            } finally {
                if (input.reset()) spare = input;
            }
        }

        synchronized void release(long plan) {
            if (id != 0) call(take().text("releasePlan").id(plan));
        }

        @Override public synchronized void run() {
            if (id != 0) {
                destroy(id);
                spare = null;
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

    private Wire request(String op) { return state.take().text(op); }

    private byte[] send(Wire input) {
        try {
            return state.call(input);
        } finally {
            Reference.reachabilityFence(this);
        }
    }

    private <T> T call(Wire input) { return Wire.decode(send(input)); }

    public int threads() { return threads; }
    public boolean inTransaction() { return call(request("inTransaction")); }

    /** Execute one CLI command. Command errors cancel an open transaction. */
    public Map<String, Object> execute(String command) {
        return call(request("execute").text(command));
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
        return commit(request("apply").strings(changes));
    }

    /** Atomically apply removals followed by additions. */
    public Delta applyFacts(List<Fact> add, List<Fact> remove) {
        return commit(request("applyFacts").facts(add).facts(remove));
    }

    public Delta applyFacts(List<Fact> add) { return applyFacts(add, List.of()); }

    public boolean contains(String table, Object... values) {
        try {
            return state.contains(table, values);
        } finally {
            Reference.reachabilityFence(this);
        }
    }

    public boolean[] containsMany(String table, List<? extends List<?>> rows) {
        byte[] hits = send(request("containsMany").text(table).rows(rows));
        boolean[] result = new boolean[hits.length];
        for (int i = 0; i < hits.length; i++) result[i] = hits[i] != 0;
        return result;
    }

    /** One group per input. Each null projects a column, in table order. */
    public List<List<List<Object>>> queryMany(String table, List<? extends List<?>> patterns) {
        return call(request("queryMany").text(table).rows(patterns));
    }

    public void createIndex(String table, int... columns) {
        Wire request = request("createIndex").text(table).number(columns.length);
        for (int column : columns) request.number(column);
        send(request);
    }

    public void subscribe(String... tables) {
        send(request("subscribe").strings(Arrays.asList(tables)));
    }

    public void subscribeAll() { send(request("subscribeAll")); }

    public boolean exists(String pattern) { return call(request("exists").text(pattern)); }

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

    public void save(Path path) { send(request("save").text(path.toString())); }
    public void load(Path path) { send(request("load").text(path.toString())); }
    public static void verify(Path path) {
        ByteBuffer input = new Wire().text("verify").text(path.toString()).data();
        invokeDirect(0, input, input.position());
    }

    public Map<String, Object> compact() { return execute("compact"); }
    public void setProfiling(boolean enabled) { send(request("setProfiling").number(enabled ? 1 : 0)); }
    public boolean profiling() { return call(request("profiling")); }
    public Map<String, Object> lastProfile() { return call(request("lastProfile")); }
    public void resetProfile() { send(request("resetProfile")); }

    @SuppressWarnings("unchecked")
    public PreparedQuery prepare(String pattern, String... parameters) {
        List<String> names = List.of(parameters);
        Map<String, Object> plan = call(request("prepare").text(pattern).strings(names));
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
            return Engine.this.request(op).id(id);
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
