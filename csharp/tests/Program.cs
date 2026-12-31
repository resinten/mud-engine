using System;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading.Tasks;
using Resinten.Mud;
using static Resinten.Mud.MudEngine;
using static Resinten.Mud.MudValue;

static class Program
{
    static void Check(bool condition)
    {
        if (!condition) throw new Exception("Unexpected result");
    }

    static void Throws<T>(Action action) where T : Exception
    {
        try { action(); }
        catch (T) { return; }
        throw new Exception($"Expected {typeof(T).Name}");
    }

    static void TestWorld(string path)
    {
        const string name = "Zoë\0猫🚪\"";
        Throws<ArgumentOutOfRangeException>(() => new MudEngine(0));
        using var world = new MudEngine(2);
        using var other = new MudEngine();
        Check(world.Threads == 2 && other.Threads == 1);
        world.CreateIndex("Has", 0, 1);
        world.Apply("CanOpen(p,c) :- Has(p,k), Fits(k,c)");
        using var plan = world.Prepare("Has(p,k), Fits(k,c)", "p");
        Check(plan.Parameters.SequenceEqual(new[] { "p" }) && plan.Columns.SequenceEqual(new[] { "c", "k" }));
        world.Subscribe("CanOpen");
        var key = new Fact("Has", name, long.MinValue);
        Fact[] facts = { key, key, new Fact("Fits", long.MinValue, long.MaxValue) };
        var saved = world.ApplyFacts(add: facts);
        Check(saved.Added.Length == 1 && saved.Removed.Length == 0);
        Check(world.ApplyFacts(facts, facts).Added.Length == 0);
        Check(!other.Contains("Has", name, long.MinValue));
        Check(world.Contains("CanOpen", name, long.MaxValue));
        Check(world.Exists("?CanOpen(_,_)") && !world.Contains("Has", "Zoë", long.MinValue));
        var probes = new[] { Row(name, long.MinValue), Row(name, "missing"), Row(name, long.MinValue) };
        Check(world.ContainsMany("Has", probes).SequenceEqual(new[] { true, false, true }));
        Check(world.ContainsMany("Has").Length == 0 && world.QueryMany("Has").Length == 0);
        var groups = world.QueryMany("Has", Row(name, Any), Row("nobody", Any), Row(Any, Any), probes[0]);
        Check(groups[0][0][0] == long.MinValue && groups[1].Length == 0);
        Check(groups[2][0][0] == name && groups[3][0].Length == 0);
        Check(world.Query("?Has(p,k)")[0]["p"] == name);
        world.CreateIndex("Fits", 0);
        var rows = plan.QueryMany(Row(name), Row("other"), Row(name));
        Check(rows[0][0].SequenceEqual(Row(long.MaxValue, long.MinValue)));
        Check(rows[1].Length == 0 && rows[2][0].SequenceEqual(rows[0][0]));
        Throws<MudException>(() => world.Prepare("Has(p,k)", "x"));
        Throws<MudException>(() => plan.Query());
        Throws<MudException>(() => world.Contains("Has", name, Any));
        Throws<MudException>(() => world.ContainsMany("Has", Row(name)));
        Throws<MudException>(() => world.QueryMany("Has", Row(Any)));
        Throws<EncoderFallbackException>(() => world.Contains("Has", "\ud800", 0));
        Throws<ArgumentException>(() => world.ExecuteJson("Foo()\0"));
        Throws<MudException>(() => world.Apply("Bad(1)", "commit"));
        Throws<MudException>(() => world.ApplyFacts(new[] { new Fact("Bad", 1), new Fact("Has", "oops") }, facts));
        Throws<MudException>(() => world.ApplyFacts(new[] { new Fact("Bad", 1) }, new[] { new Fact("Has", Any, 2) }));
        Check(world.Contains("Has", probes[0]) && !world.Contains("Bad", 1));
        world.ExecuteJson("begin");
        Throws<MudException>(() => world.ApplyFacts());
        Check(world.InTransaction);
        world.ExecuteJson("rollback");
        world.Save(path);
        MudEngine.Verify(path);
        world.SubscribeAll();
        Check(world.ApplyFacts(remove: new[] { key }).Removed.Length == 2);
        Check(plan.Query(name).Length == 0);
        world.Load(path);
        Throws<MudException>(() => world.Load(path + ".missing"));
        world.TrimResults();
        Check(plan.Query(name)[0][0] == long.MaxValue);
        Check(saved.Added[0].Table == "CanOpen" && saved.Added[0].Row.SequenceEqual(Row(name, long.MaxValue)));
        Check(world.ExecuteJson("tables Can").Contains("CanOpen"));
        Parallel.For(0, 1000, i =>
        {
            Check(world.Contains("Has", name, long.MinValue));
            Check(plan.Query(name)[0][1] == long.MinValue);
            if (i % 100 == 0) GC.Collect();
        });
    }

    static void LargeBatch()
    {
        using var e = new MudEngine();
        const int count = 100000;
        var facts = Enumerable.Range(0, count).Select(i => new Fact("Slot", "ship", i)).ToArray();
        var keys = facts.Select(f => f.Row).ToArray();
        e.Subscribe();
        Check(e.ApplyFacts(facts).Added.Length == 0);
        var hits = e.ContainsMany("Slot", keys);
        Check(hits.Length == count && hits.All(x => x));
        var rows = e.QueryMany("Slot", Row("ship", Any));
        Check(rows[0].Length == count);
        e.TrimResults();
        Check(rows[0].Select(r => r[0].Integer).Sum() == (long)count * (count - 1) / 2);
        string big = new string('x', 100000) + "猫";
        e.SubscribeAll();
        Check(e.ApplyFacts(new[] { new Fact("Text", big), new Fact("Flag") }).Added.Length == 2);
        Check(e.Contains("Text", big) && e.Contains("Flag"));
    }

    static void Lifetime()
    {
        var e = new MudEngine();
        var a = e.Prepare("A(x)");
        a.Dispose();
        a.Dispose();
        Throws<ObjectDisposedException>(() => a.Query());
        using var b = e.Prepare("B(x)");
        e.Dispose();
        e.Dispose();
        Throws<ObjectDisposedException>(() => b.Query());
        Throws<ObjectDisposedException>(() => e.ApplyFacts());
    }

    static void Main(string[] args)
    {
        if (args.Length == 2)
        {
            MudEngine.Verify(args[0]);
            using var world = new MudEngine();
            world.Load(args[0]);
            Check(world.Contains("Out", "a\0猫", long.MinValue));
            world.ApplyFacts(add: new[] { new Fact("Source", "C#", long.MaxValue) },
                             remove: new[] { new Fact("Source", "a\0猫", long.MinValue) });
            world.Save(args[1]);
            return;
        }
        var path = Path.Combine(Path.GetTempPath(), $"mud test 猫 {Guid.NewGuid()}.mud");
        try
        {
            TestWorld(path);
            LargeBatch();
            Lifetime();
            Console.WriteLine("C# and native ABI checks passed");
        }
        finally { File.Delete(path); }
    }
}
