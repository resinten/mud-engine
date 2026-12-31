import com.hackberrygroup.mud.Engine.Fact;
import java.lang.foreign.Arena;
import java.lang.foreign.MemorySegment;
import static java.lang.foreign.ValueLayout.*;
import static java.nio.charset.StandardCharsets.UTF_8;
import java.util.List;

/** Single-thread benchmark scratch space. Borrowed pointers live through one downcall. */
final class Inputs implements AutoCloseable {
    private final MemorySegment base;
    private Arena overflow;
    private MemorySegment block;
    private long cursor;
    private boolean busy;

    Inputs acquire() {
        if (busy) throw new IllegalStateException("reentrant benchmark call");
        busy = true;
        return this;
    }

    void requireIdle() {
        if (busy) throw new IllegalStateException("cannot release handles during a call");
    }

    Inputs(Arena owner) {
        base = owner.allocate(1 << 20, 8);
        block = base;
    }

    // A single oversized ingestion must not permanently enlarge the buffer.
    public void close() {
        if (overflow != null) overflow.close();
        overflow = null;
        block = base;
        cursor = 0;
        busy = false;
    }

    private MemorySegment reserve(long size, int alignment) {
        long at = (cursor + alignment - 1) & -alignment;
        if (size > block.byteSize() - at) {
            if (overflow == null) overflow = Arena.ofConfined();
            block = overflow.allocate(Math.max(1 << 18, size), 8);
            at = 0;
        }
        cursor = at + size;
        return block.asSlice(at, size);
    }

    private static void span(MemorySegment dest, long offset, MemorySegment data, long count) {
        dest.set(ADDRESS, offset, data);
        dest.set(JAVA_LONG, offset + 8, count);
    }

    private void string(MemorySegment dst, long at, String s) {
        var bytes = reserve(s.length(), 1);
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c >= 128) {
                if (s.codePoints().anyMatch(cp -> cp >= 0xd800 && cp <= 0xdfff))
                    throw new IllegalArgumentException("unpaired UTF-16 surrogate");
                var encoded = s.getBytes(UTF_8);
                bytes = reserve(encoded.length, 1);
                MemorySegment.copy(encoded, 0, bytes, JAVA_BYTE, 0, encoded.length);
                break;
            }
            bytes.set(JAVA_BYTE, i, (byte)c);
        }
        span(dst, at, bytes, bytes.byteSize());
    }

    MemorySegment name(String s) {
        var str = reserve(16, 8);
        string(str, 0, s);
        return str;
    }

    MemorySegment names(List<String> strings) {
        int size = strings.size();
        var data = reserve(16L * size, 8);
        for (int i = 0; i < size; i++) string(data, 16L * i, strings.get(i));
        return data;
    }

    MemorySegment columns(int[] indices) {
        var cols = reserve(4L * indices.length, 4);
        MemorySegment.copy(indices, 0, cols, JAVA_INT, 0, indices.length);
        return cols;
    }

    private void value(MemorySegment cells, long at, Object field) {
        if (field instanceof String s) {
            cells.set(JAVA_INT, at, 2);
            string(cells, at + 16, s);
        } else if (field instanceof Long || field instanceof Integer ||
                   field instanceof Short || field instanceof Byte) {
            cells.set(JAVA_INT, at, 1);
            cells.set(JAVA_LONG, at + 8, ((Number)field).longValue());
        } else if (field != null) {
            throw new IllegalArgumentException("expected string or signed integer");
        }
        // Zeroed cell means MUD_ANY. Rust rejects this outside a projection.
    }

    MemorySegment point(Object[] fields) {
        var row = reserve(16, 8);
        var values = reserve(32L * fields.length, 8).fill((byte)0);
        for (int i = 0; i < fields.length; i++) value(values, i * 32L, fields[i]);
        span(row, 0, values, fields.length);
        return row;
    }

    private void row(MemorySegment dst, long at, List<?> fields) {
        int width = fields.size();
        var values = reserve(32L * width, 8).fill((byte)0);
        for (int i = 0; i < width; i++) value(values, i * 32L, fields.get(i));
        span(dst, at, values, width);
    }

    MemorySegment rows(List<List<Object>> keys) {
        int size = keys.size();
        var data = reserve(16L * size, 8);
        for (int i = 0; i < size; i++) row(data, i * 16L, keys.get(i));
        return data;
    }

    MemorySegment facts(List<Fact> facts) {
        int size = facts.size();
        var data = reserve(32L * size, 8);
        for (int i = 0; i < size; i++) {
            var f = facts.get(i);
            string(data, i * 32L, f.table());
            row(data, i * 32L + 16, f.row());
        }
        return data;
    }
}
