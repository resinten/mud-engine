using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
using static Resinten.Mud.Native;

namespace Resinten.Mud
{
    // No pin or native allocation per string or per row. Never move a block
    // once a native struct contains a pointer into it.
    internal sealed unsafe class Input : IDisposable
    {
        internal static readonly UTF8Encoding Utf8 = new UTF8Encoding(false, true);
        private const int InitialSize = 8192;
        private readonly Resource first = Block(InitialSize);
        private readonly List<Resource> extra = new List<Resource>();
        private byte* cursor;
        private int remaining;

        private static Resource Block(int size) => new Resource(Kind.Memory, Marshal.AllocHGlobal(size));

        internal Input() { Reset(); }

        internal void Reset()
        {
            foreach (var block in extra) block.Dispose();
            extra.Clear();
            cursor = (byte*)first.Pointer;
            remaining = InitialSize;
        }

        public void Dispose()
        {
            foreach (var block in extra) block.Dispose();
            first.Dispose();
        }

        private T* Allocate<T>(int count) where T : unmanaged
        {
            int size = checked(count * sizeof(T) + 7) & ~7;
            if (size > remaining)
            {
                remaining = Math.Max(65536, size);
                var block = Block(remaining);
                extra.Add(block);
                cursor = (byte*)block.Pointer;
            }
            T* ptr = (T*)cursor;
            cursor += size;
            remaining -= size;
            return ptr;
        }

        internal Str String(string value)
        {
            if (value == null) throw new ArgumentNullException(nameof(value));
            int count = Utf8.GetByteCount(value);
            byte* storage = Allocate<byte>(checked(count + 1));
            if (count > 0)
            {
                fixed (char* chars = value)
                    Utf8.GetBytes(chars, value.Length, storage, count);
            }
            storage[count] = 0; // Also usable for legacy commands.
            return new Str { Data = storage, Len = (UIntPtr)count };
        }

        internal Str* Strings(string[] names)
        {
            if (names == null) throw new ArgumentNullException(nameof(names));
            var result = Allocate<Str>(names.Length);
            for (int i = 0; i < names.Length; i++) result[i] = String(names[i]);
            return result;
        }

        internal Row Fields(MudValue[] fields)
        {
            if (fields == null) throw new ArgumentNullException(nameof(fields));
            var result = Allocate<Cell>(fields.Length);
            for (int i = 0; i < fields.Length; i++)
            {
                MudValue value = fields[i];
                result[i] = new Cell
                {
                    Kind = value.Kind,
                    Integer = value.IsInteger ? value.Integer : 0,
                    Text = value.IsText ? String(value.Text) : default
                };
            }
            return new Row { Values = result, Len = (UIntPtr)fields.Length };
        }

        internal Row* Rows(MudValue[][] rows)
        {
            if (rows == null) throw new ArgumentNullException(nameof(rows));
            var result = Allocate<Row>(rows.Length);
            for (int i = 0; i < rows.Length; i++) result[i] = Fields(rows[i]);
            return result;
        }

        internal Record* Facts(Fact[] facts)
        {
            if (facts == null) return null;
            var result = Allocate<Record>(facts.Length);
            for (int i = 0; i < facts.Length; i++)
            {
                var fact = facts[i] ?? throw new ArgumentException("Null fact", nameof(facts));
                result[i] = new Record { Table = String(fact.Table), Row = Fields(fact.Row) };
            }
            return result;
        }
    }

    // Copy the view while the engine lock is held. No pointer escapes into
    // managed results and the same native result can serve the next call.
    internal static unsafe class Output
    {
        internal static int Count(UIntPtr n) => checked((int)n.ToUInt64());
        private static string Text(Str text) => text.Len == UIntPtr.Zero ? string.Empty :
            Input.Utf8.GetString(text.Data, Count(text.Len));

        internal static View* Check(View* v)
        {
            if (v == null) throw new MudException("Missing native result");
            if (v->Error.Len != UIntPtr.Zero) throw new MudException(Text(v->Error));
            return v;
        }

        internal static MudValue[] Fields(Row row)
        {
            var values = new MudValue[Count(row.Len)];
            for (int i = 0; i < values.Length; i++)
            {
                var cell = row.Values[i];
                if (cell.Kind == 1) values[i] = cell.Integer;
                else if (cell.Kind == 2) values[i] = Text(cell.Text);
                else throw new MudException("Invalid result kind");
            }
            return values;
        }

        private static Fact[] Changes(View* v, int group)
        {
            int first = Count(v->Offsets[group]);
            var changes = new Fact[Count(v->Offsets[group + 1]) - first];
            for (int i = 0; i < changes.Length; i++)
            {
                var fact = v->Rows[first + i];
                changes[i] = new Fact(Text(fact.Table), Fields(fact.Row));
            }
            return changes;
        }

        internal static Delta DecodeDelta(View* v)
        {
            Check(v);
            return new Delta(Changes(v, 0), Changes(v, 1));
        }

        internal static bool[] Hits(View* v)
        {
            Check(v);
            var hits = new bool[Count(v->HitCount)];
            for (int i = 0; i < hits.Length; i++) hits[i] = v->Hits[i] != 0;
            return hits;
        }

        internal static MudValue[][][] Groups(View* v)
        {
            Check(v);
            var groups = new MudValue[Count(v->GroupCount)][][];
            for (int i = 0; i < groups.Length; i++)
            {
                int start = Count(v->Offsets[i]);
                var rows = new MudValue[Count(v->Offsets[i + 1]) - start][];
                for (int j = 0; j < rows.Length; j++)
                    rows[j] = Fields(v->Rows[start + j].Row);
                groups[i] = rows;
            }
            return groups;
        }
    }
}
