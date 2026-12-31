package com.hackberrygroup.mud;

import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/** Private JNI encoding shared with src/wire.rs. No per-element JNI calls. */
final class Wire {
    private static final int INT = -1, NULL = -2, ARRAY = -3, OBJECT = -4, FALSE = -5, TRUE = -6;
    static final int RETAIN_LIMIT = 1 << 20;
    private ByteBuffer buffer = ByteBuffer.allocateDirect(1024);

    ByteBuffer data() { return buffer; }

    boolean reset() {
        buffer.clear();
        return buffer.capacity() <= RETAIN_LIMIT;
    }

    private ByteBuffer reserve(int size) {
        if (buffer.remaining() < size) {
            int capacity = Math.max(Math.addExact(buffer.position(), size),
                                    (int) Math.min(Integer.MAX_VALUE, 2L * buffer.capacity()));
            buffer = ByteBuffer.allocateDirect(capacity).put(buffer.flip());
        }
        return buffer;
    }

    Wire number(int n) {
        reserve(4).putInt(n);
        return this;
    }

    Wire id(long n) {
        reserve(8).putLong(n);
        return this;
    }

    Wire text(String s) {
        // The usual short ASCII keys go straight into the batch buffer.
        // For other keys check for unpaired surrogates before getBytes can
        // silently replace them and collapse distinct identifiers.
        int start = buffer.position();
        reserve(Math.addExact(4, s.length())).putInt(s.length());
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c < 128) {
                buffer.put((byte) c);
                continue;
            }
            if (s.codePoints().anyMatch(cp -> cp >= 0xd800 && cp <= 0xdfff)) {
                throw new IllegalArgumentException("unpaired UTF-16 surrogate");
            }
            byte[] bytes = s.getBytes(StandardCharsets.UTF_8);
            buffer.position(start);
            number(bytes.length);
            reserve(bytes.length).put(bytes);
            break;
        }
        return this;
    }

    Wire strings(List<String> values) {
        number(values.size());
        for (String s : values) text(s);
        return this;
    }

    Wire row(List<?> fields) {
        number(fields.size());
        for (Object value : fields) field(value);
        return this;
    }

    Wire key(String table, Object[] fields) {
        text(table).number(fields.length);
        for (Object value : fields) field(value);
        return this;
    }

    private void field(Object value) {
        if (value == null) number(NULL);
        else if (value instanceof String s) text(s);
        else number(INT).id(integer(value));
    }

    static long integer(Object value) {
        if (value instanceof Long || value instanceof Integer
                || value instanceof Short || value instanceof Byte) {
            return ((Number) value).longValue();
        }
        if (value == null) throw new Engine.EngineException("null fact value");
        throw new IllegalArgumentException("expected a string or signed integer");
    }

    Wire rows(List<? extends List<?>> rows) {
        number(rows.size());
        for (List<?> row : rows) row(row);
        return this;
    }

    Wire facts(List<Engine.Fact> facts) {
        number(facts.size());
        for (Engine.Fact fact : facts) text(fact.table()).row(fact.row());
        return this;
    }

    private static String readText(ByteBuffer data, int length) {
        String value = new String(data.array(), data.position(), length, StandardCharsets.UTF_8);
        data.position(data.position() + length);
        return value;
    }

    private static Object read(ByteBuffer data) {
        int tag = data.getInt();
        return switch (tag) {
            case INT -> data.getLong();
            case NULL -> null;
            case FALSE -> false;
            case TRUE -> true;
            case ARRAY -> {
                int count = data.getInt();
                List<Object> values = new ArrayList<>(count);
                for (int i = 0; i < count; i++) values.add(read(data));
                yield values;
            }
            case OBJECT -> {
                int count = data.getInt();
                Map<String, Object> values = new LinkedHashMap<>();
                for (int i = 0; i < count; i++) {
                    String key = readText(data, data.getInt());
                    values.put(key, read(data));
                }
                yield values;
            }
            default -> readText(data, tag);
        };
    }

    // Each operation has one fixed reply shape, selected by the native adapter.
    @SuppressWarnings("unchecked")
    static <T> T decode(byte[] bytes) {
        if (bytes.length == 0) return null;
        ByteBuffer data = ByteBuffer.wrap(bytes);
        Object value = read(data);
        if (data.hasRemaining()) throw new IllegalStateException("trailing JNI data");
        return (T) value;
    }
}
