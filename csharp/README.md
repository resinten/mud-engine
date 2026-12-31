# Resinten.Mud for C#

Embed the Rust rules engine in .NET games and tools. The managed assembly
targets .NET Standard 2.1. It uses the version 1 [structured C ABI](https://github.com/resinten/mud-engine/blob/feat/structured-c-abi/C_API.md).
One call transfers an entire batch. No JSON parser is required.

## Try it

The GitHub Actions C# workflow produces platform downloads for Windows
x64, Linux x64 and Apple Silicon macOS. The combined NuGet artifact
contains all three native libraries. Download and extract the artifact
into a local feed, then run this from a .NET project.

```sh
dotnet add package Resinten.Mud --prerelease --source /path/to/feed
```

```csharp
using System;
using Resinten.Mud;
using static Resinten.Mud.MudEngine;

using var world = new MudEngine();
world.Apply("CanOpen(p,c) :- Has(p,k), Fits(k,c)");
world.CreateIndex("CanOpen", 0, 1);
world.Subscribe("CanOpen");
var changes = world.ApplyFacts(add: new[] {
    new Fact("Has", "tom", "key"),
    new Fact("Fits", "key", "chest")
});
Console.WriteLine(changes.Added[0].Table);                 // CanOpen
Console.WriteLine(world.Contains("CanOpen", "tom", "chest")); // True

var hits = world.ContainsMany("CanOpen", Row("tom", "chest"), Row("ann", "chest"));
var groups = world.QueryMany("CanOpen", Row("tom", MudValue.Any), Row("ann", MudValue.Any));
Console.WriteLine(groups[0][0][0].Text);                 // chest
Console.WriteLine(groups[1].Length);                     // 0

using var actions = world.Prepare("Has(p,k), Fits(k,c)", "p");
var matches = actions.QueryMany(Row("tom"), Row("ann"));
Console.WriteLine(matches[0][0][0].Text);                // chest (columns c, k)
world.ApplyFacts(remove: new[] { new Fact("Has", "tom", "key") });
Console.WriteLine(actions.Query("tom").Length);           // 0
```

## Game integration

- Keep one engine per world. The constructor accepts a positive worker
  count, e.g. `new MudEngine(threads: 2)`. The default is one. Native
  calls are synchronous. Calls on one engine serialize, including
  disposal. Keep multi-call transactions under one application owner.
- Use `Apply` for atomic rule and fact statements in order. Use
  `ApplyFacts(add, remove)` for data. Removals precede additions.
  Duplicate additions are harmless. `Added` and `Removed` contain net
  changes. `Subscribe()` silences all deltas. `SubscribeAll()` restores
  all. Queries still see all committed tables.
- Strings and signed integers convert to `MudValue` implicitly. Read
  `IsText` or `IsInteger` and then `Text` or `Integer`. Strings use strict
  UTF-8 with embedded NUL support. `MudValue.Any` (the default value)
  projects one column only in `QueryMany`. Batches preserve duplicate
  probes and misses. A fully bound hit returns one zero-width row.
- `Exists(pattern)` checks for a match. `Query(pattern)` returns dictionaries
  keyed by variable name. Repeated calls benefit from `Prepare` with
  parameters in caller order. Its `Columns` are ordered lexically. Dispose
  prepared queries as well as engines. Results are managed snapshots and
  remain valid after subsequent calls, loads and disposal.
- Use `world.Save(path)`, `MudEngine.Verify(path)` and `world.Load(path)`
  with a native path in an existing directory. A failed load preserves
  the world. Prepared queries see the new state after compatible loads.
- Native validation errors throw `MudException`. Invalid managed arguments
  can throw `ArgumentException`. For the full console protocol, including
  manual transactions and catalog inspection, `ExecuteJson(command)` returns
  the original JSON text including any error object. Check `InTransaction`
  before continuing a manual batch.
- `TrimResults()` frees native result capacity after an unusually large
  operation. The engine keeps 8 KiB of request scratch memory and drops
  additional request blocks after each call.

### Unity desktop

Use a Unity version with .NET Standard 2.1 support. Copy
`Resinten.Mud.dll` and the matching native library from the platform
artifact into `Assets/Plugins`. In Plugin Inspector, select only the
matching desktop OS and CPU for the native file. Configure the Editor
platform too. Keep the original native filename. For macOS use an
Apple Silicon editor and player. Use `Application.persistentDataPath`
for checkpoints.

Create the engine in `Awake` and dispose it and its prepared queries in
`OnDestroy`. The public API uses ordinary managed arrays. The precompiled
assembly contains the unsafe interop code. P/Invoke uses fixed signatures,
blittable values and explicit UTF-8. It requires no runtime code generation.
Test the target player before shipping. .NET Native AOT and Unity IL2CPP
are different toolchains. Mobile, consoles and WebGL require separate
native builds or platform-specific integration.

## Build locally

From the repository root with stable Rust and the .NET 8 SDK, for Linux x64:

```sh
cargo build --release --locked --lib --no-default-features
mkdir -p csharp/artifacts/runtimes/linux-x64/native
cp target/release/libmud.so csharp/artifacts/runtimes/linux-x64/native/
dotnet pack csharp/src -c Release -o csharp/artifacts
LD_LIBRARY_PATH="$PWD/target/release" dotnet run --project csharp/tests -c Release
```

Replace the runtime directory and file with `win-x64/native/mud.dll` or
`osx-arm64/native/libmud.dylib` for those systems. Use the same revision
for every native asset. The package includes the runtime folders present
when packed. CI tests a local package on each platform before combining
artifacts. Nothing is published to NuGet.org.
