import com.hackberrygroup.mud.Engine.Fact;
import com.hackberrygroup.mud.Engine.Delta;
import java.util.Arrays;
import java.util.List;

/** Verify both adapters against a fixed oracle before measuring fresh JVMs. */
final class Compare {
    private static void check(boolean value) {
        if (!value) throw new AssertionError();
    }

    private static void rejects(Benchmark.Operation<?> call) throws Throwable {
        try {
            call.get();
            throw new AssertionError("expected invalid input to be rejected");
        } catch (IllegalArgumentException expected) {
            // Both transports must reject the call and leave the world usable.
        }
    }

    private static void test(Benchmark.World world) throws Throwable {
        try (var e = world) {
            String id = "a\0猫🚪";
            var source = new Fact("Source", List.of(id, Long.MIN_VALUE, Long.MAX_VALUE));
            var enabled = new Fact("Ready", List.of(Long.MAX_VALUE));
            var out = new Fact("Out", List.of(id, Long.MIN_VALUE));
            e.createIndex("Source", 0, 1);
            e.subscribe("Out");
            e.apply(List.of("Out(t,x) :- Source(t,x,v), Ready(v)"));
            var delta = e.applyFacts(List.of(source, source, enabled));
            check(delta.equals(new Delta(List.of(out), List.of())));
            check(e.applyFacts(List.of(source), List.of(source)).equals(new Delta(List.of(), List.of())));
            check(e.contains("Out", id, Long.MIN_VALUE));
            check(!e.contains("Out", id, String.valueOf(Long.MIN_VALUE)));
            List<List<Object>> keys = List.of(out.row(), List.of("", 0), out.row());
            check(Arrays.equals(e.containsMany("Out", keys), new boolean[]{true, false, true}));
            check(e.containsMany("Out", List.of()).length == 0);
            check(e.queryMany("Source", List.of()).isEmpty());
            var projected = e.queryMany("Source", List.of(
                    Arrays.asList(null, Long.MIN_VALUE, null), source.row()));
            check(projected.equals(List.of(List.of(List.of(id, Long.MAX_VALUE)), List.of(List.of()))));
            rejects(() -> e.contains("Out", "\ud800", 0L));
            rejects(() -> e.applyFacts(List.of(new Fact("Source", List.of(1))), List.of(source)));
            check(e.contains("Out", id, Long.MIN_VALUE));
            rejects(() -> e.prepare("???"));
            try (var plan = e.prepare("Source(t,x,v), Ready(v)", "t", "x")) {
                var snapshot = plan.queryMany(keys);
                var expected = List.of(List.of(Long.MAX_VALUE));
                check(snapshot.equals(List.of(expected, List.of(), expected)));
                check(e.applyFacts(List.of(), List.of(enabled)).equals(new Delta(List.of(), List.of(out))));
                check(plan.queryMany(keys).equals(List.of(List.of(), List.of(), List.of())));
                check(snapshot.equals(List.of(expected, List.of(), expected)));
                check(delta.added().equals(List.of(out)));
            }
        }
    }

    public static void main(String[] args) throws Throwable {
        test(new Benchmark.Jni());
        test(new ForeignWorld());
        System.out.println("JNI and FFM correctness checks passed");
    }
}
