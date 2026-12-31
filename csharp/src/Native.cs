using System;
using System.Runtime.InteropServices;

namespace Resinten.Mud
{
    // All native entry points use C calling conventions and blittable arguments.
    internal static unsafe class Native
    {
        private const string Lib = "mud";
        private const CallingConvention C = CallingConvention.Cdecl;

        [StructLayout(LayoutKind.Sequential)]
        internal struct Str { internal byte* Data; internal UIntPtr Len; }
        [StructLayout(LayoutKind.Sequential)]
        internal struct Cell { internal uint Kind; internal long Integer; internal Str Text; }
        [StructLayout(LayoutKind.Sequential)]
        internal struct Row { internal Cell* Values; internal UIntPtr Len; }
        [StructLayout(LayoutKind.Sequential)]
        internal struct Record { internal Str Table; internal Row Row; }
        [StructLayout(LayoutKind.Sequential)]
        internal struct View
        {
            internal Str Error;
            internal Record* Rows;
            internal UIntPtr RowCount;
            internal UIntPtr* Offsets;
            internal UIntPtr GroupCount;
            internal byte* Hits;
            internal UIntPtr HitCount;
        }

        [DllImport(Lib, CallingConvention = C)] internal static extern uint mud_abi_version();
        [DllImport(Lib, CallingConvention = C)] internal static extern IntPtr mud_result_new();
        [DllImport(Lib, CallingConvention = C)] internal static extern void mud_result_free(IntPtr result);
        [DllImport(Lib, CallingConvention = C)] internal static extern View* mud_result_view(IntPtr result);
        [DllImport(Lib, CallingConvention = C)] internal static extern IntPtr mud_open(UIntPtr threads, IntPtr result);
        [DllImport(Lib, CallingConvention = C)] internal static extern void mud_free(IntPtr world);
        [DllImport(Lib, CallingConvention = C)] internal static extern UIntPtr mud_threads(IntPtr world);
        [DllImport(Lib, CallingConvention = C)] internal static extern byte mud_in_transaction(IntPtr world);
        [DllImport(Lib, CallingConvention = C)] internal static extern View* mud_apply(IntPtr world, Str* lines, UIntPtr count, IntPtr result);
        [DllImport(Lib, CallingConvention = C)] internal static extern View* mud_apply_facts(IntPtr world, Record* add, UIntPtr adds, Record* remove, UIntPtr removes, IntPtr result);
        [DllImport(Lib, CallingConvention = C)] internal static extern View* mud_contains(IntPtr world, Str table, Row row, IntPtr result);
        [DllImport(Lib, CallingConvention = C)] internal static extern View* mud_exists(IntPtr world, Str pattern, IntPtr result);
        [DllImport(Lib, CallingConvention = C)] internal static extern View* mud_contains_many(IntPtr world, Str table, Row* rows, UIntPtr count, IntPtr result);
        [DllImport(Lib, CallingConvention = C)] internal static extern View* mud_query_many(IntPtr world, Str table, Row* rows, UIntPtr count, IntPtr result);
        [DllImport(Lib, CallingConvention = C)] internal static extern IntPtr mud_prepare(IntPtr world, Str pattern, Str* names, UIntPtr count, IntPtr result);
        [DllImport(Lib, CallingConvention = C)] internal static extern View* mud_plan_query_many(IntPtr world, IntPtr plan, Row* rows, UIntPtr count, IntPtr result);
        [DllImport(Lib, CallingConvention = C)] internal static extern void mud_plan_free(IntPtr plan);
        [DllImport(Lib, CallingConvention = C)] internal static extern View* mud_create_index(IntPtr world, Str table, int* columns, UIntPtr count, IntPtr result);
        [DllImport(Lib, CallingConvention = C)] internal static extern View* mud_subscribe(IntPtr world, Str* tables, UIntPtr count, IntPtr result);
        [DllImport(Lib, CallingConvention = C)] internal static extern View* mud_subscribe_all(IntPtr world, IntPtr result);
        [DllImport(Lib, CallingConvention = C)] internal static extern View* mud_save(IntPtr world, Str path, IntPtr result);
        [DllImport(Lib, CallingConvention = C)] internal static extern View* mud_load(IntPtr world, Str path, IntPtr result);
        [DllImport(Lib, CallingConvention = C)] internal static extern View* mud_verify(Str path, IntPtr result);
        [DllImport(Lib, CallingConvention = C)] internal static extern byte* mud_execute(IntPtr world, byte* command);
        [DllImport(Lib, CallingConvention = C)] internal static extern void mud_free_string(byte* reply);
    }

    internal enum Kind { Engine, Plan, Result, Memory }

    // SafeHandle provides fallback cleanup. Only raw pointers cross P/Invoke,
    // so operations explicitly keep owners alive through result decoding.
    internal sealed class Resource : SafeHandle
    {
        private readonly Kind kind;
        internal Resource(Kind kind, IntPtr pointer) : base(IntPtr.Zero, true)
        {
            this.kind = kind;
            SetHandle(pointer);
        }
        public override bool IsInvalid => handle == IntPtr.Zero;
        internal IntPtr Pointer => !IsClosed && !IsInvalid ? handle :
            throw new ObjectDisposedException(kind.ToString());

        protected override bool ReleaseHandle()
        {
            switch (kind)
            {
                case Kind.Engine: Native.mud_free(handle); break;
                case Kind.Plan: Native.mud_plan_free(handle); break;
                case Kind.Result: Native.mud_result_free(handle); break;
                case Kind.Memory: Marshal.FreeHGlobal(handle); break;
            }
            return true;
        }
    }
}
