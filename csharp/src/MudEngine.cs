using System;
using System.Collections.Generic;
using System.Threading;
using static Resinten.Mud.Native;

namespace Resinten.Mud
{
    /// <summary>One independent, synchronous world. Dispose after use.</summary>
    public sealed unsafe class MudEngine : IDisposable
    {
        internal readonly object Gate = new object();
        private readonly Resource engine;
        private readonly Input input;
        private Resource result;
        private IntPtr World => engine.Pointer;
        private IntPtr Buffer => result.Pointer;

        private static void CheckAbi()
        {
            if (IntPtr.Size != 8 || mud_abi_version() != 1)
                throw new PlatformNotSupportedException("Requires 64-bit MUD ABI v1");
        }

        public MudEngine(int threads = 1)
        {
            if (threads <= 0) throw new ArgumentOutOfRangeException(nameof(threads));
            CheckAbi();
            result = new Resource(Kind.Result, mud_result_new());
            try
            {
                var ptr = mud_open((UIntPtr)threads, Buffer);
                if (ptr == IntPtr.Zero) Output.Check(mud_result_view(Buffer));
                engine = new Resource(Kind.Engine, ptr);
                input = new Input();
            }
            catch
            {
                engine?.Dispose();
                result.Dispose();
                throw;
            }
        }

        // Serialize native access, conversion, and teardown for each world.
        private readonly struct Call : IDisposable
        {
            private readonly MudEngine owner;
            internal Call(MudEngine owner)
            {
                this.owner = owner;
                Monitor.Enter(owner.Gate);
                if (owner.engine.IsClosed)
                {
                    Monitor.Exit(owner.Gate);
                    throw new ObjectDisposedException(nameof(MudEngine));
                }
            }
            public void Dispose()
            {
                try { owner.input.Reset(); }
                finally
                {
                    Monitor.Exit(owner.Gate);
                    GC.KeepAlive(owner);
                }
            }
        }

        public void Dispose()
        {
            lock (Gate)
            {
                input.Dispose();
                result.Dispose();
                engine.Dispose();
            }
        }

        /// <summary>Release native result capacity retained after a large call.</summary>
        public void TrimResults()
        {
            using var call = new Call(this);
            var old = result;
            result = new Resource(Kind.Result, mud_result_new());
            old.Dispose();
        }

        public int Threads
        {
            get { using var call = new Call(this); return Output.Count(mud_threads(World)); }
        }

        public bool InTransaction
        {
            get { using var call = new Call(this); return mud_in_transaction(World) != 0; }
        }

        public static MudValue[] Row(params MudValue[] fields) => fields;

        public Delta Apply(params string[] changes)
        {
            using var call = new Call(this);
            return Output.DecodeDelta(mud_apply(World, input.Strings(changes), (UIntPtr)changes.Length, Buffer));
        }

        /// <summary>Commit removals followed by additions in one transaction.</summary>
        public Delta ApplyFacts(Fact[] add = null, Fact[] remove = null)
        {
            using var call = new Call(this);
            return Output.DecodeDelta(mud_apply_facts(World,
                input.Facts(add), (UIntPtr)(add?.Length ?? 0),
                input.Facts(remove), (UIntPtr)(remove?.Length ?? 0), Buffer));
        }

        public bool Contains(string table, params MudValue[] fields)
        {
            using var call = new Call(this);
            return Output.Check(mud_contains(World, input.String(table), input.Fields(fields), Buffer))->Hits[0] != 0;
        }

        public bool Exists(string pattern)
        {
            using var call = new Call(this);
            return Output.Check(mud_exists(World, input.String(pattern), Buffer))->Hits[0] != 0;
        }

        public bool[] ContainsMany(string table, params MudValue[][] keys)
        {
            using var call = new Call(this);
            return Output.Hits(mud_contains_many(World, input.String(table),
                input.Rows(keys), (UIntPtr)keys.Length, Buffer));
        }

        /// <summary>Project MudValue.Any fields in column order. One group per input.</summary>
        public MudValue[][][] QueryMany(string table, params MudValue[][] patterns)
        {
            using var call = new Call(this);
            return Output.Groups(mud_query_many(World, input.String(table),
                input.Rows(patterns), (UIntPtr)patterns.Length, Buffer));
        }

        public PreparedQuery Prepare(string pattern, params string[] parameters)
        {
            using var call = new Call(this);
            var handle = mud_prepare(World, input.String(pattern), input.Strings(parameters),
                (UIntPtr)parameters.Length, Buffer);
            var plan = new Resource(Kind.Plan, handle);
            try
            {
                var metadata = Output.Check(mud_result_view(Buffer));
                return new PreparedQuery(this, plan, metadata);
            }
            catch
            {
                plan.Dispose();
                throw;
            }
        }

        internal MudValue[][][] Run(Resource plan, MudValue[][] keys)
        {
            using var call = new Call(this);
            try
            {
                return Output.Groups(mud_plan_query_many(World, plan.Pointer,
                    input.Rows(keys), (UIntPtr)keys.Length, Buffer));
            }
            finally { GC.KeepAlive(plan); }
        }

        public Dictionary<string, MudValue>[] Query(string pattern)
        {
            using var plan = Prepare(pattern);
            var rows = plan.Query();
            var results = new Dictionary<string, MudValue>[rows.Length];
            for (int i = 0; i < rows.Length; i++)
            {
                var bindings = new Dictionary<string, MudValue>(plan.Columns.Count);
                for (int j = 0; j < rows[i].Length; j++)
                    bindings.Add(plan.Columns[j], rows[i][j]);
                results[i] = bindings;
            }
            return results;
        }

        public void CreateIndex(string table, params int[] columns)
        {
            using var call = new Call(this);
            if (columns == null) throw new ArgumentNullException(nameof(columns));
            foreach (int column in columns)
                if (column < 0) throw new ArgumentOutOfRangeException(nameof(columns));
            fixed (int* ptr = columns)
                Output.Check(mud_create_index(World, input.String(table), ptr, (UIntPtr)columns.Length, Buffer));
        }

        public void Subscribe(params string[] tables)
        {
            using var call = new Call(this);
            Output.Check(mud_subscribe(World, input.Strings(tables), (UIntPtr)tables.Length, Buffer));
        }

        public void SubscribeAll()
        {
            using var call = new Call(this);
            Output.Check(mud_subscribe_all(World, Buffer));
        }

        public void Save(string path)
        {
            using var call = new Call(this);
            Output.Check(mud_save(World, input.String(path), Buffer));
        }

        public void Load(string path)
        {
            using var call = new Call(this);
            Output.Check(mud_load(World, input.String(path), Buffer));
        }

        public static void Verify(string path)
        {
            CheckAbi();
            using var temp = new Input();
            using var output = new Resource(Kind.Result, mud_result_new());
            Output.Check(mud_verify(temp.String(path), output.Pointer));
        }

        /// <summary>Legacy command protocol. Errors are returned in the JSON response.</summary>
        public string ExecuteJson(string command)
        {
            using var call = new Call(this);
            if (command == null) throw new ArgumentNullException(nameof(command));
            if (command.IndexOf('\0') >= 0) throw new ArgumentException("NUL in command", nameof(command));
            byte* reply = mud_execute(World, input.String(command).Data);
            if (reply == null) throw new MudException("Missing native response");
            try
            {
                int len = 0;
                while (reply[len] != 0) len = checked(len + 1);
                return Input.Utf8.GetString(reply, len);
            }
            finally { mud_free_string(reply); }
        }
    }

    public sealed class PreparedQuery : IDisposable
    {
        private readonly MudEngine owner;
        private readonly Resource plan;
        public IReadOnlyList<string> Parameters { get; }
        public IReadOnlyList<string> Columns { get; }

        internal unsafe PreparedQuery(MudEngine owner, Resource plan, View* metadata)
        {
            this.owner = owner;
            this.plan = plan;
            Parameters = Names(metadata->Rows[0].Row);
            Columns = Names(metadata->Rows[1].Row);
        }

        private static IReadOnlyList<string> Names(Row row) =>
            Array.AsReadOnly(Array.ConvertAll(Output.Fields(row), value => value.Text));

        public MudValue[][] Query(params MudValue[] values) => QueryMany(values)[0];
        public MudValue[][][] QueryMany(params MudValue[][] rows) => owner.Run(plan, rows);

        public void Dispose()
        {
            lock (owner.Gate) plan.Dispose();
        }
    }
}
