import com.hackberrygroup.mud.Engine.Delta;
import com.hackberrygroup.mud.Engine.Fact;
import com.hackberrygroup.mud.Engine.EngineException;
import java.lang.foreign.MemorySegment;
import static java.lang.foreign.ValueLayout.*;
import static java.nio.charset.StandardCharsets.UTF_8;
import java.util.ArrayList;
import java.util.List;

/** ABI v1, LP64. Copy each result before the next use of its MudResult. */
@SuppressWarnings("restricted")
final class Views {
    private Views() {}

    private static int count(MemorySegment data, long at) {
        return Math.toIntExact(data.get(JAVA_LONG, at));
    }

    // Only widen pointers from the trusted C library, using its exact span lengths.
    private static MemorySegment span(MemorySegment s, long at, int width) {
        return s.get(ADDRESS, at).reinterpret((long)width * count(s, at + 8));
    }

    private static String text(MemorySegment s, long at) {
        return new String(span(s, at, 1).toArray(JAVA_BYTE), UTF_8);
    }

    static MemorySegment check(MemorySegment pointer) {
        if (pointer.address() == 0) throw new IllegalStateException("null result");
        var view = pointer.reinterpret(64);
        if (count(view, 8) != 0) throw new EngineException(text(view, 0));
        return view;
    }

    static boolean[] hits(MemorySegment ptr) {
        var bytes = span(check(ptr), 48, 1);
        var result = new boolean[Math.toIntExact(bytes.byteSize())];
        for (int i = 0; i < result.length; i++) result[i] = bytes.get(JAVA_BYTE, i) != 0;
        return result;
    }

    static boolean hit(MemorySegment ptr) {
        return span(check(ptr), 48, 1).get(JAVA_BYTE, 0) != 0;
    }

    private static List<Object> row(MemorySegment rows, long at) {
        var cells = span(rows, at, 32);
        var values = new ArrayList<Object>(count(rows, at + 8));
        for (long i = 0; i < cells.byteSize(); i += 32) {
            switch (cells.get(JAVA_INT, i)) {
                case 1 -> values.add(cells.get(JAVA_LONG, i + 8));
                case 2 -> values.add(text(cells, i + 16));
                default -> throw new IllegalStateException("unexpected output type");
            }
        }
        return values;
    }

    private static List<Fact> changes(MemorySegment rows, int first, int end) {
        var facts = new ArrayList<Fact>(end - first);
        for (int i = first; i < end; i++) {
            facts.add(new Fact(text(rows, i * 32L), row(rows, i * 32L + 16)));
        }
        return List.copyOf(facts);
    }

    static Delta delta(MemorySegment ptr) {
        var view = check(ptr);
        if (count(view, 40) != 2) throw new IllegalStateException("missing groups");
        var offsets = view.get(ADDRESS, 32).reinterpret(24);
        var rows = span(view, 16, 32);
        int split = count(offsets, 8);
        return new Delta(changes(rows, 0, split), changes(rows, split, count(offsets, 16)));
    }

    static List<List<List<Object>>> groups(MemorySegment ptr) {
        var view = check(ptr);
        int n = count(view, 40);
        var groups = new ArrayList<List<List<Object>>>(n);
        if (n == 0) return groups;
        var rows = span(view, 16, 32);
        var offsets = view.get(ADDRESS, 32).reinterpret((n + 1L) * 8);
        int first = 0;
        for (int g = 0; g < n; g++) {
            int end = count(offsets, (g + 1L) * 8);
            var group = new ArrayList<List<Object>>(end - first);
            for (int i = first; i < end; i++) group.add(row(rows, i * 32L + 16));
            groups.add(group);
            first = end;
        }
        return groups;
    }
}
