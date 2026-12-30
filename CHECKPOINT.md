# Checkpoint format

The envelope starts with the eight bytes `MUDSNAP\0` (one final NUL byte),
then a one-byte codec ID, the payload, and a little-endian u32 IEEE CRC32
of everything before the checksum. Decoding rejects unknown IDs, invalid
checksums and trailing payload data.

## Binary V1 (ID 1)

Integers describing lengths and counts are unsigned little-endian u32
unless specified. A string is a byte length followed by UTF-8 bytes.

1. Table count.
2. For each table, write the table name string, arity (u16), and visible
   row count. For each visible row, write one byte indicating assertion
   status (1 for asserted, 0 for derived only) followed by one string per
   column. Each string contains a canonical engine literal, including the
   quotes and JSON escaping for text, or signed decimal for i64 values.
   Nullary predicates have no column strings. A row with both kinds of
   support appears once as asserted.
3. Rule count, followed by one string per rule in the engine's positive
   Datalog syntax. The reader parses these as rules only. It never executes
   checkpoint content as commands.

Row order has no semantic meaning. File hashes may vary across equivalent
worlds. The format stores no native pointers, hash seeds or platform-sized
integers. Materialized results are trusted, so changing evaluation semantics
may require a migration.

V1 stores no support counts. On load, after restoring configured indexes,
the engine detects recursive tables and counts proofs for stored acyclic
view rows, including direct assertions. A large join can therefore increase
load time. Verification alone skips this step. Existing V1 files remain
compatible.

## Adding another codec

Assign a new ID and add a variant to `CheckpointFormat` in
[src/checkpoint.rs](src/checkpoint.rs). Match it in the encoder and
dispatch its ID in the decoder. Keep old readers for existing saves.
Each reader returns a fully initialized candidate store, including indexes.
The envelope, replacement protocol and command layer are shared across codecs.

## Reference timings

Run `cargo bench --locked --bench checkpoint`. Each player has one asserted
location and one derived destination. Ten exit facts and a join rule complete
the world. Times are medians of seven replacements and seven loads into
fresh engines on one Linux x86-64 cloud machine with a warm filesystem cache.

| Players | File bytes | Save including sync and readback | Load including indexes |
|---:|---:|---:|---:|
| 5,000 | 143,001 | 2.74 ms | 9.14 ms |
| 10,000 | 288,001 | 6.54 ms | 29.71 ms |
| 100,000 | 3,078,001 | 37.23 ms | 409.36 ms |

Storage, string lengths, rules, index cardinality and allocator behavior
affect these numbers. Replacing a large live world also frees its old contents.
