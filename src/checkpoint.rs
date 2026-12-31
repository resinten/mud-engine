//! Single-file snapshots. The envelope owns version selection and integrity,
//! while each codec owns its payload and restores a separate candidate store.
use super::*;
use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::Path;

const MAGIC: &[u8; 8] = b"MUDSNAP\0";

#[derive(Debug, Default, Clone, Copy)]
#[non_exhaustive]
pub enum CheckpointFormat {
    #[default]
    BinaryV1,
}

impl CheckpointFormat {
    fn encode(self, store: &Store) -> Result<Vec<u8>> {
        let mut out = MAGIC.to_vec();
        match self {
            Self::BinaryV1 => {
                out.push(1);
                binary::write(store, &mut out)?;
            }
        }
        let sum = crc32fast::hash(&out);
        out.extend(sum.to_le_bytes());
        Ok(out)
    }
    fn decode(bytes: &[u8]) -> Result<Store> {
        if bytes.len() < 13 || !bytes.starts_with(MAGIC) {
            return Err("invalid checkpoint header".into());
        }
        let (data, sum) = bytes.split_at(bytes.len() - 4);
        if crc32fast::hash(data).to_le_bytes() != sum {
            return Err("checkpoint checksum mismatch".into());
        }
        match data[8] {
            1 => binary::read(&data[9..]),
            v => Err(format!("unsupported checkpoint format {v}")),
        }
    }
}

impl Engine {
    /// Atomically install a verified snapshot of committed state.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        self.save_as(path, CheckpointFormat::default())
    }
    pub fn save_as(&self, path: impl AsRef<Path>, format: CheckpointFormat) -> Result<()> {
        if self.in_transaction() {
            return Err("commit or roll back before saving".into());
        }
        let path = path.as_ref();
        let bytes = format.encode(&self.live)?;
        install(path, &bytes).map_err(|e| format!("save {}: {e}", path.display()))
    }
    /// Replace this world only after fully decoding the candidate.
    pub fn load(&mut self, path: impl AsRef<Path>) -> Result<()> {
        if self.in_transaction() {
            return Err("commit or roll back before loading".into());
        }
        let mut candidate = read_store(path.as_ref())?;
        self.settings.restore(&mut candidate)?;
        candidate.restore_supports();
        self.live = candidate;
        self.reset_profile();
        #[cfg(feature = "debug-server")]
        self.stop_debug();
        Ok(())
    }
    /// Decode and check the stored world without rebuilding runtime support counts.
    pub fn verify(path: impl AsRef<Path>) -> Result<()> {
        read_store(path.as_ref()).map(drop)
    }
}

fn read_store(path: &Path) -> Result<Store> {
    if !fs::metadata(path)
        .map_err(|e| format!("read {}: {e}", path.display()))?
        .is_file()
    {
        return Err("expected a regular checkpoint file".into());
    }
    let bytes = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    CheckpointFormat::decode(&bytes)
}

fn install(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    // Avoid clobbering unrelated files when a command contains a typo.
    let replace = match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.is_file() {
                return Err(Error::other("expected a regular file"));
            }
            let mut prefix = [0; 8];
            File::open(path)?.read_exact(&mut prefix)?;
            if &prefix != MAGIC {
                return Err(Error::other("destination is not a MUD checkpoint"));
            }
            true
        }
        Err(e) if e.kind() == ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.rewind()?;
    let mut buf = [0u8; 32768];
    for part in bytes.chunks(buf.len()) {
        tmp.read_exact(&mut buf[..part.len()])?;
        if &buf[..part.len()] != part {
            return Err(Error::other("checkpoint readback failed"));
        }
    }
    if replace {
        tmp.persist(path)?;
    } else {
        tmp.persist_noclobber(path)?;
    }
    #[cfg(unix)]
    File::open(dir).and_then(|d| d.sync_all()).map_err(|e| {
        Error::other(format!(
            "checkpoint installed but directory sync failed: {e}"
        ))
    })?;
    Ok(())
}

mod binary {
    use super::*;
    fn size(out: &mut Vec<u8>, n: usize) -> Result<()> {
        out.extend(
            u32::try_from(n)
                .map_err(|_| "checkpoint field exceeds u32")?
                .to_le_bytes(),
        );
        Ok(())
    }
    fn string(out: &mut Vec<u8>, s: &str) -> Result<()> {
        size(out, s.len())?;
        out.extend_from_slice(s.as_bytes());
        Ok(())
    }

    pub(super) fn write(store: &Store, out: &mut Vec<u8>) -> Result<()> {
        size(out, store.tables.len())?;
        for (name, t) in &store.tables {
            string(out, name)?;
            out.extend(
                u16::try_from(t.arity)
                    .map_err(|_| "too many columns for binary v1")?
                    .to_le_bytes(),
            );
            size(out, t.rows.len())?;
            // Asserted rows can also have derived support. DRed will check
            // that support when the assertion is later removed.
            for row in &t.facts {
                out.push(1);
                for s in row.iter() {
                    string(out, store.dict.literal(*s))?
                }
            }
            if t.facts.len() != t.rows.len() {
                for row in &t.rows {
                    if !t.facts.is_empty() && t.facts.contains(row) {
                        continue;
                    }
                    out.push(0);
                    for s in row.iter() {
                        string(out, store.dict.literal(*s))?
                    }
                }
            }
        }
        size(out, store.rules.len())?;
        for (head, body) in store.rules.keys() {
            string(
                out,
                &format!(
                    "{} :- {}",
                    head.render(),
                    body.iter().map(Atom::render).collect::<Vec<_>>().join(", ")
                ),
            )?;
        }
        Ok(())
    }

    struct Input<'a>(&'a [u8]);
    impl<'a> Input<'a> {
        fn take(&mut self, n: usize) -> Result<&'a [u8]> {
            let (part, rest) = self.0.split_at_checked(n).ok_or("truncated checkpoint")?;
            self.0 = rest;
            Ok(part)
        }
        fn size(&mut self) -> Result<usize> {
            Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()) as usize)
        }
        fn string(&mut self) -> Result<&'a str> {
            let n = self.size()?;
            std::str::from_utf8(self.take(n)?).map_err(|_| "invalid checkpoint text".into())
        }
    }

    pub(super) fn read(data: &[u8]) -> Result<Store> {
        let mut input = Input(data);
        let mut store = Store::default();
        for _ in 0..input.size()? {
            let name = input.string()?;
            if !variable(name)
                || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
                || store.tables.contains_key(name)
            {
                return Err("invalid or duplicate table".into());
            }
            let arity = u16::from_le_bytes(input.take(2)?.try_into().unwrap()) as usize;
            let mut t = ivm::Table::new(arity);
            let count = input.size()?;
            if count > input.0.len() / (1 + 5 * arity) {
                return Err("invalid checkpoint row count".into());
            }
            t.rows.reserve(count);
            for _ in 0..count {
                let asserted = match input.take(1)?[0] {
                    0 => false,
                    1 => true,
                    _ => return Err("invalid row flag".into()),
                };
                let mut row = Row::with_capacity(arity);
                for _ in 0..arity {
                    let s = input.string()?;
                    let mut p = Parser(s);
                    let term = p.term()?;
                    if variable(s) || term != s || !p.0.is_empty() {
                        return Err("invalid literal".into());
                    }
                    row.push(store.dict.intern(Scalar::from_literal(&term)));
                }
                if !t.restore_row(row, asserted) {
                    return Err("duplicate checkpoint row".into());
                }
            }
            store.tables.insert(name.to_owned(), t);
        }
        for _ in 0..input.size()? {
            let (head, body) = parse_statement(input.string()?)?;
            if body.is_empty() {
                return Err("expected a checkpoint rule".into());
            }
            for a in std::iter::once(&head).chain(&body) {
                if !store.tables.contains_key(&a.0) {
                    return Err("unknown checkpoint table".into());
                }
                store.check(a)?;
            }
            if store.install_rule((head, body)).is_none() {
                return Err("duplicate checkpoint rule".into());
            }
        }
        if !input.0.is_empty() {
            return Err("unexpected checkpoint data".into());
        }
        Ok(store)
    }
}
