import com.hackberrygroup.mud.Engine.Delta;
import com.hackberrygroup.mud.Engine.Fact;
import java.lang.foreign.*;
import static java.lang.foreign.ValueLayout.*;
import java.lang.invoke.MethodHandle;
import java.nio.file.Path;
import java.util.List;

/**
 * Experiment only. One benchmark thread, one live plan, fixed workload inputs.
 * Uses JDK 22's final FFM API. No JNI calls, shared engine handles or callbacks.
 */
@SuppressWarnings("restricted")
final class ForeignWorld implements Benchmark.World {
    private static final Linker LINKER = Linker.nativeLinker();
    private static final SymbolLookup LIB = SymbolLookup.libraryLookup(
            Path.of("../target/release/libmud.so").toAbsolutePath(), Arena.global());
    // MudStr and MudRow have the same by-value ABI on Linux x86-64.
    private static final MemoryLayout SPAN = MemoryLayout.structLayout(ADDRESS, JAVA_LONG);

    private static MethodHandle bind(String name, MemoryLayout result, MemoryLayout... args) {
        var type = result == null ? FunctionDescriptor.ofVoid(args) : FunctionDescriptor.of(result, args);
        return LINKER.downcallHandle(LIB.find("mud_" + name).orElseThrow(), type);
    }

    static {
        if (ADDRESS.byteSize() != 8 || JAVA_LONG.byteAlignment() != 8)
            throw new UnsupportedOperationException("requires 64-bit ABI");
        try {
            int version = (int)bind("abi_version", JAVA_INT).invokeExact();
            if (version != 1) throw new UnsupportedOperationException("MUD ABI " + version);
        } catch (Throwable t) {
            throw new ExceptionInInitializerError(t);
        }
    }

    private static final MethodHandle NEW = bind("new", ADDRESS);
    private static final MethodHandle FREE = bind("free", null, ADDRESS);
    private static final MethodHandle RESULT = bind("result_new", ADDRESS);
    private static final MethodHandle RELEASE = bind("result_free", null, ADDRESS);
    private static final MethodHandle VIEW = bind("result_view", ADDRESS, ADDRESS);
    private static final MethodHandle APPLY = bind("apply", ADDRESS, ADDRESS, ADDRESS, JAVA_LONG, ADDRESS);
    private static final MethodHandle FACTS = bind("apply_facts", ADDRESS, ADDRESS,
            ADDRESS, JAVA_LONG, ADDRESS, JAVA_LONG, ADDRESS);
    private static final MethodHandle POINT = bind("contains", ADDRESS, ADDRESS, SPAN, SPAN, ADDRESS);
    private static final MethodHandle BULK = bind("contains_many", ADDRESS,
            ADDRESS, SPAN, ADDRESS, JAVA_LONG, ADDRESS);
    private static final MethodHandle QUERY = bind("query_many", ADDRESS,
            ADDRESS, SPAN, ADDRESS, JAVA_LONG, ADDRESS);
    private static final MethodHandle INDEX = bind("create_index", ADDRESS,
            ADDRESS, SPAN, ADDRESS, JAVA_LONG, ADDRESS);
    private static final MethodHandle SUBSCRIBE = bind("subscribe", ADDRESS,
            ADDRESS, ADDRESS, JAVA_LONG, ADDRESS);
    private static final MethodHandle PREPARE = bind("prepare", ADDRESS,
            ADDRESS, SPAN, ADDRESS, JAVA_LONG, ADDRESS);
    private static final MethodHandle RUN = bind("plan_query_many", ADDRESS,
            ADDRESS, ADDRESS, ADDRESS, JAVA_LONG, ADDRESS);
    private static final MethodHandle DROP = bind("plan_free", null, ADDRESS);

    private final Arena owner = Arena.ofConfined();
    private final Inputs input = new Inputs(owner);
    private MemorySegment engine;
    private MemorySegment result;
    private Query active;

    ForeignWorld() {
        try {
            engine = (MemorySegment) NEW.invokeExact();
            result = (MemorySegment) RESULT.invokeExact();
        } catch (Throwable t) {
            close();
            throw new IllegalStateException(t);
        }
    }

    private Inputs begin() {
        if (engine == null) throw new IllegalStateException("world closed");
        return input.acquire();
    }

    public void subscribe(String... names) throws Throwable {
        try (var in = begin()) {
            Views.check((MemorySegment) SUBSCRIBE.invokeExact(engine, in.names(List.of(names)),
                    (long)names.length, result));
        }
    }

    public void createIndex(String table, int... columns) throws Throwable {
        try (var in = begin()) {
            Views.check((MemorySegment) INDEX.invokeExact(engine, in.name(table),
                    in.columns(columns), (long)columns.length, result));
        }
    }

    public Delta apply(List<String> commands) throws Throwable {
        try (var in = begin()) {
            var lines = in.names(commands);
            return Views.delta((MemorySegment) APPLY.invokeExact(engine, lines,
                    lines.byteSize() / 16, result));
        }
    }

    public Delta applyFacts(List<Fact> add, List<Fact> remove) throws Throwable {
        try (var in = begin()) {
            var additions = in.facts(add);
            var removals = in.facts(remove);
            return Views.delta((MemorySegment) FACTS.invokeExact(engine, additions,
                    additions.byteSize() / 32, removals, removals.byteSize() / 32, result));
        }
    }

    public boolean contains(String table, Object... fields) throws Throwable {
        try (var in = begin()) {
            return Views.hit((MemorySegment) POINT.invokeExact(engine, in.name(table),
                    in.point(fields), result));
        }
    }

    public boolean[] containsMany(String table, List<List<Object>> keys) throws Throwable {
        try (var in = begin()) {
            var rows = in.rows(keys);
            return Views.hits((MemorySegment) BULK.invokeExact(engine, in.name(table),
                    rows, rows.byteSize() / 16, result));
        }
    }

    public List<List<List<Object>>> queryMany(String table, List<List<Object>> keys) throws Throwable {
        try (var in = begin()) {
            var rows = in.rows(keys);
            return Views.groups((MemorySegment) QUERY.invokeExact(engine, in.name(table),
                    rows, rows.byteSize() / 16, result));
        }
    }

    public Benchmark.Plan prepare(String pattern, String... parameters) throws Throwable {
        if (active != null) throw new IllegalStateException("one plan per benchmark world");
        try (var in = begin()) {
            var plan = (MemorySegment) PREPARE.invokeExact(engine, in.name(pattern),
                    in.names(List.of(parameters)), (long)parameters.length, result);
            if (plan.address() == 0) {
                Views.check((MemorySegment) VIEW.invokeExact(result));
                throw new IllegalStateException("null plan");
            }
            active = new Query(plan);
            return active;
        }
    }

    private final class Query implements Benchmark.Plan {
        private final MemorySegment plan;
        Query(MemorySegment plan) { this.plan = plan; }

        public List<List<List<Object>>> queryMany(List<List<Object>> keys) throws Throwable {
            if (active != this) throw new IllegalStateException("plan closed");
            try (var in = begin()) {
                var rows = in.rows(keys);
                return Views.groups((MemorySegment) RUN.invokeExact(engine, plan, rows,
                        rows.byteSize() / 16, result));
            }
        }

        public void close() {
            if (active == this) {
                input.requireIdle();
                active = null;
                release(DROP, plan);
            }
        }
    }

    private static void release(MethodHandle free, MemorySegment ptr) {
        try {
            free.invokeExact(ptr);
        } catch (Throwable t) {
            throw new IllegalStateException(t);
        }
    }

    public void close() {
        if (!owner.scope().isAlive()) return;
        input.requireIdle();
        if (active != null) active.close();
        if (result != null) release(RELEASE, result);
        if (engine != null) release(FREE, engine);
        engine = null;
        owner.close();
    }

    public static void main(String[] args) throws Throwable {
        Benchmark.compare(ForeignWorld::new);
    }
}
