"""Run from java/ with a JDK 22+ and both release libraries built."""
import argparse
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from compare import sample, ROOT


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runs", type=int, default=6, help="fresh process pairs, alternating order")
    parser.add_argument("--long-probes", action="store_true",
                        help="measure only point and bulk after 256 warm-up batches")
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs must be positive")
    if sys.platform != "linux" or os.uname().machine != "x86_64":
        parser.error("this experiment targets Linux x86-64")
    os.chdir(ROOT)
    subprocess.run(["cc", "-std=c11", "-fsyntax-only", "benchmarks/ffm/layout.c"], check=True)
    classes = "target/ffm"
    cp = os.pathsep.join(["target/mud.jar", classes])
    subprocess.run(["javac", "--release", "22", "-encoding", "UTF-8", "-Xlint:all", "-Werror",
                    "-cp", "target/mud.jar", "-d", classes, "benchmarks/Benchmark.java",
                    *sorted(Path("benchmarks/ffm").glob("*.java"))], check=True)
    jvm = ["java", "-Xms32m", "-Xmx512m", "-XX:ActiveProcessorCount=1", "-XX:+UseSerialGC",
           "--enable-native-access=ALL-UNNAMED", "-Dmud.allocations=true", "-cp", cp]
    if args.long_probes:
        jvm.append("-Dmud.longProbes=true")
    jni = "-Djava.library.path=target/release"
    subprocess.run([*jvm, jni, "Compare"], check=True)
    # Keep the JNI library off the FFM worker's path. It opens libmud.so by absolute path.
    commands = {"jni": [*jvm, jni, "Benchmark"],
                "ffm": [*jvm, "-Djava.library.path=target/ffm", "ForeignWorld"]}
    results = {name: [] for name in commands}
    for i in range(args.runs):
        for name in (reversed(commands) if i % 2 else commands):
            row = sample(commands[name])
            print(json.dumps(dict(run=i, binding=name, **row)), flush=True)
            results[name].append(row)
    print("Median ms except allocated Java bytes and peak process MiB")
    print("operation                  JNI          FFM     FFM vs JNI   FFM lower")
    for key in results["jni"][0]:
        a, b = ([entry[key] for entry in series] for series in results.values())
        j, f = median(a), median(b)
        change = f"{f/j-1:+.1%}" if j else "n/a"
        wins = sum(y < x for x, y in zip(a, b))
        print(f"{key:19} {j:11.3f} {f:12.3f} {change:>12} {wins:6}/{args.runs}")


if __name__ == "__main__":
    main()
