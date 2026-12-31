//! Streaming expansion of BinaryV1 snapshots. See src/checkpoint.rs in mud.
//! Keeping the new modulus a multiple of the old one gives each new shard
//! exactly one parent. No merging, full-engine decode or rule evaluation is
//! needed on the coordinator. The worker still validates the resulting file.
use crate::{peer::Fleet, placement::owner};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};

struct Input {
    file: BufReader<File>,
    crc: crc32fast::Hasher,
}

impl Input {
    fn bytes(&mut self, dest: &mut [u8]) -> io::Result<()> {
        self.file.read_exact(dest)?;
        self.crc.update(dest);
        Ok(())
    }

    fn number(&mut self) -> io::Result<u32> {
        let mut buf = [0; 4];
        self.bytes(&mut buf)?;
        Ok(u32::from_le_bytes(buf))
    }

    fn field(&mut self, buf: &mut Vec<u8>) -> io::Result<()> {
        let size = self.number()? as usize;
        if size > 64 * 1024 * 1024 {
            return Err(io::Error::other("oversized partition field"));
        }
        buf.resize(size + 4, 0);
        buf[..4].copy_from_slice(&(size as u32).to_le_bytes());
        self.bytes(&mut buf[4..])
    }

    fn finish(mut self) -> io::Result<()> {
        let mut sum = [0; 4];
        self.file.read_exact(&mut sum)?;
        if self.crc.finalize().to_le_bytes() != sum || self.file.read(&mut [0])? != 0 {
            return Err(io::Error::other(
                "invalid source snapshot checksum or length",
            ));
        }
        Ok(())
    }
}

struct Child {
    id: usize,
    out: BufWriter<File>,
    count_at: u64,
    rows: u32,
}

pub(super) fn restore(
    file: File,
    parent: usize,
    old: usize,
    wanted: &[bool],
    fleet: &mut Fleet,
) -> io::Result<()> {
    let mut input = Input {
        file: BufReader::new(file),
        crc: crc32fast::Hasher::new(),
    };
    let mut header = [0; 9];
    input.bytes(&mut header)?;
    if &header != b"MUDSNAP\0\x01" {
        return Err(io::Error::other("partition splitting requires BinaryV1"));
    }
    let tables = input.number()?;
    let mut children = Vec::new();
    let mut slots = vec![None; wanted.len()];
    for id in (parent..wanted.len()).step_by(old).filter(|&id| wanted[id]) {
        let mut out = BufWriter::new(tempfile::tempfile()?);
        out.write_all(&header)?;
        out.write_all(&tables.to_le_bytes())?;
        slots[id] = Some(children.len());
        children.push(Child {
            id,
            out,
            count_at: 0,
            rows: 0,
        });
    }

    let mut field = Vec::new();
    for _ in 0..tables {
        input.field(&mut field)?;
        let mut arity = [0; 2];
        input.bytes(&mut arity)?;
        for child in &mut children {
            child.out.write_all(&field)?;
            child.out.write_all(&arity)?;
            child.count_at = child.out.stream_position()?;
            child.out.write_all(&[0; 4])?;
            child.rows = 0;
        }
        let arity = u16::from_le_bytes(arity);
        if arity == 0 {
            return Err(io::Error::other("missing partition key"));
        }
        for _ in 0..input.number()? {
            let mut asserted = [0];
            input.bytes(&mut asserted)?;
            input.field(&mut field)?;
            let key = std::str::from_utf8(&field[4..]).map_err(io::Error::other)?;
            let id = owner(key, wanted.len());
            if id % old != parent {
                return Err(io::Error::other("row belongs to a different partition"));
            }
            // Copy both asserted and derived tuples with the original flag.
            // A live move can request just a subset of this parent's children.
            let mut target = slots[id].map(|slot| &mut children[slot]);
            if let Some(child) = &mut target {
                child.rows += 1;
                child.out.write_all(&asserted)?;
                child.out.write_all(&field)?;
            }
            for _ in 1..arity {
                input.field(&mut field)?;
                if let Some(child) = &mut target {
                    child.out.write_all(&field)?;
                }
            }
        }
        for child in &mut children {
            child.out.seek(SeekFrom::Start(child.count_at))?;
            child.out.write_all(&child.rows.to_le_bytes())?;
            child.out.seek(SeekFrom::End(0))?;
        }
    }
    let rules = input.number()?;
    for child in &mut children {
        child.out.write_all(&rules.to_le_bytes())?;
    }
    for _ in 0..rules {
        input.field(&mut field)?;
        for child in &mut children {
            child.out.write_all(&field)?;
        }
    }
    input.finish()?;
    for child in children {
        let mut file = child.out.into_inner().map_err(|e| e.into_error())?;
        let sum = super::checksum(&mut file)?;
        file.seek(SeekFrom::End(0))?;
        file.write_all(&sum.to_le_bytes())?;
        file.rewind()?;
        fleet.import(child.id, &mut file)?;
    }
    Ok(())
}
