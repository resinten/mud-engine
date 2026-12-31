package com.hackberrygroup.mud;

import java.nio.file.Files;
import java.nio.file.Path;
import java.util.AbstractList;
import java.util.Arrays;
import java.util.List;
import java.util.Map;
import java.util.concurrent.Executors;
import static com.hackberrygroup.mud.Engine.*;

public final class EngineTest {
    static void check(boolean ok) {
        if (!ok) throw new AssertionError();
    }

    static void fails(Class<? extends RuntimeException> type, Runnable task) {
        try {
            task.run();
        } catch (RuntimeException e) {
            if (type.isInstance(e)) return;
            throw e;
        }
        throw new AssertionError("expected " + type.getName());
    }

    static void transactions() {
        fails(EngineException.class, () -> new Engine(0));
        try (Engine e = new Engine(2); Engine other = new Engine()) {
            check(e.threads() == 2 && other.threads() == 1);
            e.execute("begin");
            e.execute("Player(1)");
            check(e.inTransaction() && !e.contains("Player", 1));
            fails(EngineException.class, () -> e.applyFacts(List.of()));
            check(e.inTransaction());
            e.execute("rollback");
            fails(EngineException.class, () -> e.apply(List.of("Player(1)", "broken")));
            fails(EngineException.class, () -> e.apply(List.of("Player(1)", "commit")));
            check(!e.inTransaction() && e.tables().isEmpty());
            Fact tom = fact("Player", "tom");
            Delta d = e.applyFacts(List.of(tom, tom), List.of(tom));
            check(d.added().equals(List.of(tom)) && d.removed().isEmpty());
            check(e.applyFacts(List.of(tom)).added().isEmpty());
            check(!other.contains("Player", "tom"));
            fails(EngineException.class, () -> e.applyFacts(List.of(fact("Player", 2, 3)), List.of(tom)));
            check(e.exists("Player(\"tom\")"));
            e.execute("begin");
            e.execute("Player(42)");
            fails(EngineException.class, () -> e.execute("Player(1,2)"));
            check(!e.inTransaction() && !e.contains("Player", 42));
            check(e.applyFacts(List.of(), List.of(tom)).removed().equals(List.of(tom)));
        }
    }

    static void lookups() throws Exception {
        Path dir = Files.createTempDirectory("mud-java");
        Path snap = dir.resolve("world-猫.mud");
        String value = "abc\0猫🚪\\\"".repeat(12000);
        try (Engine e = new Engine()) {
            e.createIndex("Watch", 0, 1);
            e.apply(List.of("Out(t,x) :- Watch(t,x,_)", "Can(t,x) :- Out(t,x)"));
            e.subscribe("Can");
            e.setProfiling(true);
            check(e.profiling() && e.lastProfile() == null);
            Delta d = e.applyFacts(List.of(fact("Watch", value, 1, "b"),
                    fact("Watch", value, 1L, "a"), fact("Limit", Long.MIN_VALUE, Long.MAX_VALUE)));
            check(d.added().equals(List.of(fact("Can", value, 1L))));
            check((long) e.lastProfile().get("rule_evaluations") == 3);
            e.resetProfile();
            check(e.lastProfile() == null);
            e.setProfiling(false);
            check(e.contains("Limit", Long.MIN_VALUE, Long.MAX_VALUE));
            check(!e.contains("Can", value, "1"));
            check(e.rules("Can").size() == 1 && e.tables("Can").size() == 1);
            var keys = List.of(row(value, 1), row(value, 2), row(value, 1));
            check(Arrays.equals(e.containsMany("Out", keys), new boolean[]{true, false, true}));
            check(e.queryMany("Watch", List.of(row(value, null, null), row("other", 1, null),
                    row(value, 1, "b"))).equals(List.of(
                    List.of(row(1L, "a"), row(1L, "b")), List.of(), List.of(row()))));
            check(e.queryMany("Unknown", keys).equals(List.of(List.of(), List.of(), List.of())));
            check(e.containsMany("Out", List.of()).length == 0);
            fails(EngineException.class, () -> e.containsMany("Out", List.of(row(value, null))));
            fails(EngineException.class, () -> e.queryMany("Watch", List.of(row(value))));
            fails(IllegalArgumentException.class, () -> e.contains("X", false));
            fails(IllegalArgumentException.class, () -> e.contains("X", "\ud800"));
            e.subscribeAll();
            e.execute("Allowed(\"a\")");
            e.save(snap);
            Engine.verify(snap);
            try (var q = e.prepare("Watch(t,x,v), Allowed(v)", "t", "x")) {
                check(q.parameters().equals(List.of("t","x")) && q.columns().equals(List.of("v")));
                check(q.queryMany(keys).equals(List.of(List.of(row("a")), List.of(), List.of(row("a")))));
                e.execute("-Allowed(\"a\")");
                check(q.query(value, 1).isEmpty());
                e.load(snap);
                e.applyFacts(List.of(fact("Temp", "gone")));
                e.applyFacts(List.of(), List.of(fact("Temp", "gone")));
                check((long) e.compact().get("reclaimed") == 1);
                check(q.query(value, 1).equals(List.of(row("a"))));
                check(e.query("Allowed(tag)").equals(List.of(Map.of("tag","a"))));
            }
        } finally {
            Files.deleteIfExists(snap);
            Files.deleteIfExists(dir);
        }
    }

    static void shortKeys() {
        try (Engine e = new Engine()) {
            String key = "猫\0🚪";
            var facts = List.of(fact("One", key), fact("One", 1), fact("Two", key, key),
                    fact("Two", 1, key), fact("Two", key, 2), fact("Two", 3, 4));
            e.applyFacts(facts);
            for (var f : facts) check(e.contains(f.table(), f.row().toArray()));
            check(e.contains("Two", (byte)3, (short)4));
            check(!e.contains("One", "1") && !e.contains("Two", key, "2"));
            check(!e.contains("Two", 1, "猫") && !e.contains("Two", "", ""));
            fails(EngineException.class, () -> e.contains("Two", (Object)null, 2));
            fails(IllegalArgumentException.class, () -> e.contains("Two", key, 3.0));
            fails(IllegalArgumentException.class, () -> e.contains("One", "\ud800"));
            fails(IllegalArgumentException.class, () -> e.contains("One", 2, 3, "\ud800"));
            check(e.contains("One", key));
        }
    }

    static void buffers() throws Exception {
        Wire wire = new Wire();
        var first = wire.data();
        check(first.isDirect() && first.position() == 0);
        check(wire.text("small").reset() && wire.data() == first && first.position() == 0);
        String big = "x".repeat(Wire.RETAIN_LIMIT + 1) + "猫";
        check(!wire.text(big).reset());
        try (Engine e = new Engine()) {
            Fact large = fact("Key", big, Long.MIN_VALUE);
            var saved = e.applyFacts(List.of(large));
            check(e.contains("Key", big, Long.MIN_VALUE));
            fails(EngineException.class, () -> e.contains("Key", 1));
            fails(EngineException.class, () -> e.contains("Key", 1, null));
            fails(IllegalArgumentException.class, () -> e.contains("Key", "a", "\udfff"));
            fails(IllegalArgumentException.class, () -> e.containsMany("Key", List.of(row("a", false))));
            check(!e.contains("Key", "", 0));
            check(e.applyFacts(List.of(large)).added().isEmpty());
            check(e.applyFacts(List.of(), List.of(large)).removed().equals(saved.added()));
            check(saved.added().equals(List.of(large)));
            e.applyFacts(List.of(fact("Zero"), fact("Key", "a", 1), fact("Key", "b", 2),
                    fact("Wide", "a", 1, "β", 2, "c", 3)));
            check(e.contains("Zero") && e.contains("Wide", "a", (byte)1, "β", (short)2, "c", 3L));

            // Caller code can reenter while the outer request is being encoded.
            List<List<Object>> nested = new AbstractList<>() {
                public int size() { return 2; }
                public List<Object> get(int i) {
                    check(e.contains("Zero"));
                    check(e.containsMany("Key", List.of(row("a", 1)))[0]);
                    return row("a", i);
                }
            };
            check(Arrays.equals(e.containsMany("Key", nested), new boolean[]{false, true}));
            var pool = Executors.newFixedThreadPool(3);
            try {
                var futures = new java.util.ArrayList<java.util.concurrent.Future<?>>();
                for (String name : List.of("a", "b", "c")) {
                    futures.add(pool.submit(() -> {
                        var keys = List.of(row(name, 1), row(name, 2));
                        for (int i = 0; i < 500; i++) {
                            check(e.contains("Key", name, 1) == name.equals("a"));
                            check(Arrays.equals(e.containsMany("Key", keys),
                                    new boolean[]{name.equals("a"), name.equals("b")}));
                        }
                    }));
                }
                for (var future : futures) future.get();
            } finally {
                pool.shutdownNow();
            }
        }
    }

    static void lifetime() {
        Engine e = new Engine();
        var q = e.prepare("A(x)");
        q.close();
        q.close();
        fails(IllegalStateException.class, q::query);
        var remaining = e.prepare("B(x)");
        e.close();
        e.close();
        fails(IllegalStateException.class, () -> e.execute("B(1)"));
        fails(IllegalStateException.class, () -> e.contains("A", 1));
        fails(IllegalStateException.class, remaining::query);
        remaining.close();
    }

    public static void main(String[] args) throws Exception {
        transactions();
        lookups();
        shortKeys();
        buffers();
        lifetime();
        System.out.println("Java engine checks passed");
    }
}
