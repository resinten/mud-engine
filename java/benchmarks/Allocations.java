import com.hackberrygroup.mud.Engine;
import com.sun.management.ThreadMXBean;
import java.lang.management.ManagementFactory;
import java.util.ArrayList;
import java.util.List;
import java.util.function.IntSupplier;

/** HotSpot diagnostic. Counts Java heap bytes on this thread, excluding native storage. */
public final class Allocations {
    private static final ThreadMXBean BEAN = ManagementFactory.getPlatformMXBean(ThreadMXBean.class);
    private static final int SIZE = 2048;

    private static void sample(String label, IntSupplier operation) {
        int hits = 0;
        for (int i = 0; i < 100; i++) hits += operation.getAsInt();
        long start = BEAN.getCurrentThreadAllocatedBytes();
        for (int i = 0; i < 200; i++) hits += operation.getAsInt();
        long bytes = BEAN.getCurrentThreadAllocatedBytes() - start;
        if (hits != 300 * SIZE / 2) throw new AssertionError();
        System.out.printf("%s: %d heap bytes per %d probes%n", label, bytes / 200, SIZE);
    }

    public static void main(String[] args) {
        if (BEAN == null || !BEAN.isThreadAllocatedMemorySupported()) {
            throw new UnsupportedOperationException("requires JVM thread allocation counters");
        }
        BEAN.setThreadAllocatedMemoryEnabled(true);
        try (Engine e = new Engine()) {
            var keys = new ArrayList<List<Object>>();
            var facts = new ArrayList<Engine.Fact>();
            for (int i = 0; i < SIZE; i++) {
                String tenant = "tenant-" + (i % 16);
                keys.add(Engine.row(tenant, i));
                if (i % 2 == 0) facts.add(Engine.fact("Out", tenant, i));
            }
            e.subscribe();
            e.applyFacts(facts);
            sample("contains", () -> {
                int hits = 0;
                for (var key : keys) {
                    if (e.contains("Out", key.get(0), key.get(1))) hits++;
                }
                return hits;
            });
            sample("containsMany", () -> {
                int hits = 0;
                for (boolean hit : e.containsMany("Out", keys)) if (hit) hits++;
                return hits;
            });
        }
    }
}
