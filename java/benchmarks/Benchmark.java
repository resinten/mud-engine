import com.hackberrygroup.mud.Engine;
import com.hackberrygroup.mud.Engine.Delta;
import com.hackberrygroup.mud.Engine.Fact;
import com.sun.management.ThreadMXBean;
import java.lang.management.ManagementFactory;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.function.Supplier;

/** Keep the workload and timing boundaries in sync with compare.py. */
public final class Benchmark {
    // Keep the same fact and key representations without initializing Engine
    // (and loading the JNI library) in the standalone FFM worker.
    private static List<Object> row(Object... fields) {
        return Collections.unmodifiableList(Arrays.asList(fields.clone()));
    }

    private static Fact fact(String name, Object... fields) {
        return new Fact(name, Arrays.asList(fields));
    }

    private static boolean recording;
    private static final ThreadMXBean heap = Boolean.getBoolean("mud.allocations")
            ? ManagementFactory.getPlatformMXBean(ThreadMXBean.class) : null;

    interface Plan extends AutoCloseable {
        List<List<List<Object>>> queryMany(List<List<Object>> rows) throws Throwable;
        void close();
    }

    // Benchmark adapters only. The production JAR still compiles on Java 17.
    interface World extends AutoCloseable {
        void subscribe(String... names) throws Throwable;
        void createIndex(String name, int... columns) throws Throwable;
        Delta apply(List<String> commands) throws Throwable;
        Delta applyFacts(List<Fact> add, List<Fact> remove) throws Throwable;
        default Delta applyFacts(List<Fact> add) throws Throwable { return applyFacts(add, List.of()); }
        boolean contains(String name, Object... row) throws Throwable;
        boolean[] containsMany(String name, List<List<Object>> rows) throws Throwable;
        List<List<List<Object>>> queryMany(String name, List<List<Object>> rows) throws Throwable;
        Plan prepare(String query, String... params) throws Throwable;
        void close();
    }

    static final class Jni implements World {
        private final Engine e = new Engine();
        public void subscribe(String... names) { e.subscribe(names); }
        public void createIndex(String name, int... cols) { e.createIndex(name, cols); }
        public Delta apply(List<String> commands) { return e.apply(commands); }
        public Delta applyFacts(List<Fact> add, List<Fact> remove) { return e.applyFacts(add, remove); }
        public boolean contains(String name, Object... row) { return e.contains(name, row); }
        public boolean[] containsMany(String name, List<List<Object>> rows) {
            return e.containsMany(name, rows);
        }
        public List<List<List<Object>>> queryMany(String name, List<List<Object>> rows) {
            return e.queryMany(name, rows);
        }
        public Plan prepare(String query, String... params) {
            var plan = e.prepare(query, params);
            return new Plan() {
                public List<List<List<Object>>> queryMany(List<List<Object>> rows) {
                    return plan.queryMany(rows);
                }
                public void close() { plan.close(); }
            };
        }
        public void close() { e.close(); }
    }

    @FunctionalInterface
    interface Operation<T> { T get() throws Throwable; }

    private static long allocated() {
        return heap == null ? 0 : heap.getCurrentThreadAllocatedBytes();
    }

    private static void check(boolean ok) {
        if (!ok) throw new AssertionError();
    }

    @FunctionalInterface
    private interface Check<T> { void accept(T value) throws Throwable; }

    private static <T> void measure(String name, Operation<T> operation, Check<T> verify) throws Throwable {
        boolean extended = Boolean.getBoolean("mud.longProbes");
        int count = extended ? 51 : 11;
        long[] samples = new long[count], bytes = new long[count];
        for (int i = extended ? -256 : -6; i < samples.length; i++) {
            long before = allocated();
            long start = System.nanoTime();
            T result = operation.get();
            long elapsed = System.nanoTime() - start;
            if (i >= 0) bytes[i] = allocated() - before;
            verify.accept(result);
            if (i >= 0) samples[i] = elapsed;
        }
        Arrays.sort(samples);
        if (recording) {
            System.out.println(name + "=" + samples[count / 2]);
            if (heap != null) {
                Arrays.sort(bytes);
                System.out.println(name + "_bytes=" + bytes[count / 2]);
            }
        }
    }

    private static void setup(World e) throws Throwable {
        e.subscribe();
        for (String table : List.of("Watch", "Owner", "Ready", "Enabled", "Hit", "Out")) {
            e.createIndex(table, 0, 1);
        }
        e.apply(List.of("Hit(t,x) :- Watch(t,x,v), Enabled(t,v)",
                        "Out(t,x) :- Hit(t,x), Ready(t,x), Owner(t,x)"));
    }

    private static List<Fact> data(int count) {
        List<Fact> facts = new ArrayList<>();
        for (int i = 0; i < 16; i++) {
            String t = "tenant-" + i;
            for (long v = 0; v < 256; v++) facts.add(fact("Enabled", t, v));
            for (long x = 0; x < count; x++) {
                facts.add(fact("Owner", t, x));
                facts.add(fact("Ready", t, x));
                for (int j = 0; j < 4; j++) facts.add(fact("Watch", t, x, x % 64 + 64 * j));
            }
        }
        return facts;
    }

    private static void verifyHits(boolean[] hits) {
        check(hits.length == 2048);
        for (int i = 0; i < hits.length; i++) check(hits[i] == (i % 2 == 0));
    }

    private static void run(World world) throws Throwable {
        try (World e = world) {
            setup(e);
            var facts = data(1024);
            check(facts.size() == 102400);
            long before = allocated();
            long start = System.nanoTime();
            var change = e.applyFacts(facts);
            long elapsed = System.nanoTime() - start;
            long bytes = allocated() - before;
            check(change.added().isEmpty() && change.removed().isEmpty());
            if (heap == null && e instanceof Jni jni) {
                check((long) jni.e.tables("Out").get(0).get("count") == 16384);
            } else {
                check(e.queryMany("Out", List.of(row(null, null))).get(0).size() == 16384);
            }
            String label = recording && !Boolean.getBoolean("mud.longProbes") ? "ingest" : "first_ingest";
            System.out.println(label + "=" + elapsed);
            if (heap != null) System.out.println(label + "_bytes=" + bytes);

            var owners = new ArrayList<Fact>();
            var keys = new ArrayList<List<Object>>();
            var patterns = new ArrayList<List<Object>>();
            var expected = new ArrayList<List<List<Object>>>();
            for (int i = 0; i < 16; i++) {
                String t = "tenant-" + i;
                for (long x = 0; x < 64; x++) {
                    owners.add(fact("Owner", t, x));
                    for (long k : new long[]{x, x + 1024}) {
                        keys.add(row(t, k));
                        patterns.add(row(t, k, null));
                        if (k >= 1024) expected.add(List.of());
                        else {
                            var fields = new ArrayList<>(List.of(x, x + 64, x + 128, x + 192));
                            fields.sort((a,b) -> a.toString().compareTo(b.toString()));
                            expected.add(fields.stream().map(v -> row(v)).toList());
                        }
                    }
                }
            }
            measure("point", () -> {
                boolean[] hits = new boolean[keys.size()];
                for (int i = 0; i < keys.size(); i++) {
                    var key = keys.get(i);
                    hits[i] = e.contains("Out", key.get(0), key.get(1));
                }
                return hits;
            }, Benchmark::verifyHits);
            measure("bulk", () -> e.containsMany("Out", keys), Benchmark::verifyHits);
            if (Boolean.getBoolean("mud.longProbes")) return;
            measure("project", () -> e.queryMany("Watch", patterns), groups -> check(groups.equals(expected)));
            try (var q = e.prepare("Watch(t,x,v), Enabled(t,v)", "t", "x")) {
                measure("prepared", () -> q.queryMany(keys), groups -> check(groups.equals(expected)));
            }
            for (boolean visible : new boolean[]{false, true}) {
                if (visible) e.subscribe("Out");
                measure(visible ? "visible" : "hidden", () -> List.of(
                        e.applyFacts(List.of(), owners), e.applyFacts(owners)), pair -> {
                    var lost = pair.get(0);
                    var gained = pair.get(1);
                    check(lost.removed().size() == (visible ? 1024 : 0));
                    check(lost.removed().equals(gained.added()));
                    check(lost.added().isEmpty() && gained.removed().isEmpty());
                    check(e.contains("Out", "tenant-0", 0));
                });
            }
        }
    }

    // Python supplies the initial checkpoint and verifies the edited one.
    private static void exchange(Path input, Path output) {
        try (Engine e = new Engine(2)) {
            Engine.verify(input);
            e.load(input);
            check(e.contains("Out", "a\0猫🚪", Long.MIN_VALUE));
            var changes = e.applyFacts(
                    List.of(fact("Source", "java", Long.MAX_VALUE)),
                    List.of(fact("Source", "a\0猫🚪", Long.MIN_VALUE)));
            check(changes.added().contains(fact("Out", "java", Long.MAX_VALUE)));
            check(changes.removed().contains(fact("Out", "a\0猫🚪", Long.MIN_VALUE)));
            e.save(output);
        }
    }

    static void compare(Supplier<World> factory) throws Throwable {
        if (Boolean.getBoolean("mud.allocations")) {
            if (heap == null || !heap.isThreadAllocatedMemorySupported())
                throw new UnsupportedOperationException("requires HotSpot allocation counters");
            heap.setThreadAllocatedMemoryEnabled(true);
        }
        if (!Boolean.getBoolean("mud.longProbes")) run(factory.get());
        recording = true;
        run(factory.get());
    }

    public static void main(String[] args) throws Throwable {
        if (args.length == 2) exchange(Path.of(args[0]), Path.of(args[1]));
        else compare(Jni::new);
    }
}
