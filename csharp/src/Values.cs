using System;
using System.Globalization;

namespace Resinten.Mud
{
    public sealed class MudException : Exception
    {
        internal MudException(string message) : base(message) { }
    }

    // The default value is the projection marker and is valid only in QueryMany.
    public readonly struct MudValue : IEquatable<MudValue>
    {
        internal readonly uint Kind;
        private readonly long number;
        private readonly string text;
        private MudValue(uint kind, long number, string text)
        {
            Kind = kind;
            this.number = number;
            this.text = text;
        }

        public static MudValue Any => default;
        public bool IsText => Kind == 2;
        public bool IsInteger => Kind == 1;
        public string Text => IsText ? text : throw new InvalidOperationException("Expected text");
        public long Integer => IsInteger ? number : throw new InvalidOperationException("Expected integer");
        public static implicit operator MudValue(long n) => new MudValue(1, n, null);
        public static implicit operator MudValue(string s) =>
            new MudValue(2, 0, s ?? throw new ArgumentNullException(nameof(s)));
        public override string ToString() => IsText ? text :
            IsInteger ? number.ToString(CultureInfo.InvariantCulture) : "_";
        public bool Equals(MudValue other) => Kind == other.Kind && number == other.number && text == other.text;
        public override bool Equals(object obj) => obj is MudValue other && Equals(other);
        public override int GetHashCode() => HashCode.Combine(Kind, number, text);
        public static bool operator ==(MudValue a, MudValue b) => a.Equals(b);
        public static bool operator !=(MudValue a, MudValue b) => !a.Equals(b);
    }

    public sealed class Fact
    {
        public string Table { get; }
        public MudValue[] Row { get; }
        public Fact(string table, params MudValue[] row)
        {
            Table = table ?? throw new ArgumentNullException(nameof(table));
            Row = row ?? throw new ArgumentNullException(nameof(row));
        }
    }

    public sealed class Delta
    {
        public Fact[] Added { get; }
        public Fact[] Removed { get; }
        internal Delta(Fact[] added, Fact[] removed) { Added = added; Removed = removed; }
    }
}
