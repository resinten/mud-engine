# Experimental Java API

Embed one or more independent MUD worlds in a JVM. The Java 17+ JAR and
its matching native library use the same Rust engine and V1 checkpoints
as Python. There is no server process or third-party Java dependency.

## Build and run

Use a JDK 17 or later, a stable Rust toolchain and Bash (Git Bash on Windows).
From the repository root run `bash java/build.sh test`. This builds the JAR,
runs Rust adapter tests and exercises the Java API with JNI checks enabled.
The Java crate has its own `Cargo.lock`. Existing Rust and Python builds do
not need a JDK.

| File | Location |
| --- | --- |
| Java classes | `java/target/mud.jar` |
| Linux | `java/target/release/libmud_java.so` |
| macOS | `java/target/release/libmud_java.dylib` |
| Windows | `java/target/release/mud_java.dll` |

The [Java workflow](https://github.com/resinten/mud-engine/actions/workflows/java.yml)
also bundles the JAR and library by platform. Use both files from the
same build. The native library must match the JVM architecture. Add
`mud.jar` to your classpath and its native library directory to
`java.library.path`. JDK 24+ users can explicitly enable native access
for classpath code with `--enable-native-access=ALL-UNNAMED`.

Save this as `Demo.java` in the repository root.

```java
import com.hackberrygroup.mud.Engine;
import java.util.List;
import static com.hackberrygroup.mud.Engine.*;

public class Demo {
    public static void main(String[] args) {
        try (Engine game = new Engine()) {
            game.createIndex("Action", 0, 1);
            game.execute("HasAction(room,item) :- Action(room,item,_)");
            game.subscribe("HasAction");
            var delta = game.applyFacts(List.of(
                fact("Action", "hall", "door", "open"),
                fact("Action", "hall", "door", "lock"),
                fact("Allowed", "tom", "open")
            ));
            System.out.println(delta.added());

            var hits = game.containsMany("HasAction",
                List.of(row("hall", "door"), row("hall", "window")));
            System.out.println(java.util.Arrays.toString(hits)); // [true, false]
            System.out.println(game.queryMany("Action",
                List.of(row("hall", "door", null)))); // [[[lock], [open]]]

            try (var plan = game.prepare(
                    "Action(r,i,v), Allowed(p,v)", "p", "r", "i")) {
                System.out.println(plan.query("tom", "hall", "door")); // [[open]]
            }
        }
    }
}
```

```sh
java -Djava.library.path=java/target/release -cp java/target/mud.jar Demo.java
```

## Choosing an API

| Operation | Java |
| --- | --- |
| Run a command | `game.execute("Player(1)")` returns a map matching the [command protocol](../README.md#command-protocol) |
| Commit ordered textual statements | `game.apply(List.of("Player(1)", "Ready(x) :- Player(x)"))` |
| Commit structured tuples | `game.applyFacts(add, remove)` takes lists of `Fact`. Removals precede additions. Both batch methods return `Delta` with `added()` and `removed()` |
| Read committed data | `game.contains("Player", 1)`, `game.exists("Player(_)")`, `game.query("Ready(x)")` |
| Inspect the catalog | `game.tables()`, `game.rules("Can")`. Both accept an optional prefix |
| Filter returned deltas | `game.subscribe("Out", "Watch")`, `game.subscribe()` for none, `game.subscribeAll()` to restore all |
| Configure execution | `new Engine(2)` for two commit workers, one by default. `game.createIndex("Watch", 0, 1)` registers a composite index |
| Checkpoints | `game.save(path)`, `Engine.verify(path)`, `game.load(path)` use `java.nio.file.Path` |
| Reclaim unused interned values | `game.compact()` between transactions. This is synchronous |
| Profile | `game.setProfiling(true)`, `game.lastProfile()`, `game.resetProfile()`. Disable with `game.setProfiling(false)` after sampling. [Rust counters](../README.md#reading-a-profile) exclude JNI and Java conversion |

Inputs are strings or signed Java byte, short, int and long values. Returned
integers use `Long`. All lookup batches keep input order, duplicates and
empty groups. `containsMany` returns a primitive `boolean[]`. In `queryMany`,
use `row(...)` for nullable patterns. Each null projects one column in table
order. Use `row((Object) null)` for a single wildcard. A fully bound hit
has one empty tuple, a miss has zero tuples. All reads see committed data.

A prepared query accepts inputs in `parameters()` order and returns tuples
in `columns()` order. Call `plan.queryMany(List.of(row(...), row(...)))`
for multiple inputs. It sees new commits, indexes and compatible checkpoint
loads. Close plans when finished. Closing their engine also frees them.

Use try-with-resources. Each engine serializes native operations, and the
JVM cleaner is a fallback. Keep an explicit `begin` through `commit` on an
exclusively owned engine, or prefer the single-call batch APIs. A command
error throws `Engine.EngineException` and cancels the open transaction.
Java argument validation can fail before the engine sees a command. Check
`inTransaction()` if handling an error during manual staging.

## Compare with Python

Use the Python wheel built from the same source and the JAR from the
build above. Run these commands from the repository root in a Python 3.10+ virtual environment.

```sh
python -m pip install .
python java/benchmarks/compare.py --interop-only
python java/benchmarks/compare.py --runs 6
```

The driver verifies a Python → Java → Python checkpoint exchange before
timing. It alternates fresh JVM and Python processes, checks results
outside the timers, and prints per-process JSON followed by medians. On
Linux, use `taskset -c 1` before the Python command to pin both runtimes
to one available CPU. See [recorded results](../BENCHMARK.md#java-and-python).

To include the original Java prototype, put its matching JAR and native
library in the same directory and add `--baseline /path/to/directory`.
Six runs exercise all six execution orders.

## Experimental C ABI comparison

[The FFM benchmark](../BENCHMARK.md#java-foreign-function-and-memory-experiment)
compares this Java 17 binding with a JDK 22+ client of the structured
C ABI. Its sources live under `benchmarks/ffm` and are excluded from
`mud.jar`. Existing games continue to use JNI with no API changes.

## Memory and JNI

These optimizations apply automatically. `contains` returns a primitive
boolean from JNI. One- and two-field keys pass strings and integers
directly. Wider keys and zero-field facts use the same typed buffer as
batches. Prefer `containsMany` when your application already has a list
of keys.

Each structured batch makes one JNI call. The engine writes UTF-8 and
signed integers into a direct request buffer. Rust reads it in place.
Rust also reuses its reply storage and copies completed batch results to
the JVM. You can keep earlier results across calls and after closing the
engine.

Each engine caches at most 1 MiB of direct request storage and 1 MiB
of native reply storage. Larger calls grow these buffers temporarily.
Closing the engine drops its cache. The JVM reclaims unreachable direct
buffers on its own schedule. Allow room for the old and new buffers during
growth if setting `-XX:MaxDirectMemorySize`. Large transactions and returned
Java objects can still raise peak memory well above the cache limits.
Use checkpoints for persistence. The private JNI encoding can change
between builds.
