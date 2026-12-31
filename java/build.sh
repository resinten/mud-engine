#!/usr/bin/env bash
# Run from any directory with stable Rust and a JDK (17+) on PATH.
set -euo pipefail
cd "$(dirname "$0")"
cargo build --release --locked
mkdir -p target/classes target/test-classes
javac --release 17 -encoding UTF-8 -Xlint:all -Werror -d target/classes src/main/java/com/hackberrygroup/mud/*.java
jar --create --file target/mud.jar -C target/classes .
if [[ ${1:-} == test ]]; then
    cargo test --release --locked
    javac --release 17 -encoding UTF-8 -Xlint:all -Werror -cp target/mud.jar -d target/test-classes src/test/java/com/hackberrygroup/mud/*.java
    sep=:
    if [[ ${OS:-} == Windows_NT ]]; then sep=';'; fi
    java -Xcheck:jni -Djava.library.path=target/release -cp "target/mud.jar${sep}target/test-classes" com.hackberrygroup.mud.EngineTest
fi
