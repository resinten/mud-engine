import com.hackberrygroup.mud.Engine;
import static com.hackberrygroup.mud.Engine.*;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.function.Consumer;
import java.util.function.Supplier;

/** Keep the workload and timing boundaries in sync with compare.py. */
public final class Benchmark {
    private static boolean recording;

    private static void check(boolean ok) {
        if (!ok) throw new AssertionError();
    }

    private static <T> void measure(String name, Supplier<T> operation, Consumer<T> verify) {
        long[] samples = new long[11];
        for (int i = -6; i < samples.length; i++) {
            long start = System.nanoTime();
            T result = operation.get();
            long elapsed = System.nanoTime() - start;
            verify.accept(result);
            if (i >= 0) samples[i] = elapsed;
        }
        Arrays.sort(samples);
        if (recording) System.out.println(name + "=" + samples[5]);
    }

    private static void setup(Engine e) {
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

    private static void run() {
        try (Engine e = new Engine()) {
            setup(e);
            var facts = data(1024);
            check(facts.size() == 102400);
            long start = System.nanoTime();
            var change = e.applyFacts(facts);
            long elapsed = System.nanoTime() - start;
            check(change.added().isEmpty() && (long) e.tables("Out").get(0).get("count") == 16384);
            System.out.println((recording ? "ingest=" : "first_ingest=") + elapsed);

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

    public static void main(String[] args) {
        if (args.length == 2) exchange(Path.of(args[0]), Path.of(args[1]));
        else {
            run();
            recording = true;
            run();
        }
    }
}
