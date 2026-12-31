//! CURRENT is the sole publication point. Workers have no durable identity.
//! Local stores lock the directory. Remote writers use distinct object names
//! and compare-and-swap CURRENT so a losing writer cannot overwrite live data.
mod backend;

use crate::peer::Peer;
use backend::Backend;
use mud_cluster_protocol::VERSION;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::PathBuf;

#[derive(Serialize, Deserialize)]
struct Head {
    version: u32,
    workers: usize,
    epoch: u64,
    snapshot: u64,
    checksums: Vec<u32>,
    // One range per writer since the last checkpoint, not one entry per batch.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    writers: BTreeMap<u64, String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    snapshot_writer: String,
}

impl Head {
    fn validate(&self, workers: usize, writer: &str) -> io::Result<()> {
        if self.version != VERSION
            || self.workers != workers
            || self.snapshot > self.epoch
            || self.checksums.len() != if self.snapshot == 0 { 0 } else { workers }
        {
            return Err(io::Error::other(
                "incompatible state version, worker count or checkpoint",
            ));
        }
        let remote = !writer.is_empty();
        let valid = |id: &str| backend::valid_id(id) && id != writer;
        if self.writers.keys().next().copied()
            != (remote && self.epoch > 0).then_some(self.snapshot.max(1))
            || self
                .writers
                .iter()
                .any(|(&n, id)| n > self.epoch || !valid(id))
            || (!self.snapshot_writer.is_empty()) != (remote && self.snapshot > 0)
            || (!self.snapshot_writer.is_empty() && !valid(&self.snapshot_writer))
        {
            return Err(io::Error::other("invalid or reused state writer ID"));
        }
        Ok(())
    }

    fn journal(&self, epoch: u64) -> String {
        let writer = self
            .writers
            .range(..=epoch)
            .next_back()
            .map_or("", |(_, id)| id);
        key(writer, &format!("batch-{epoch}"))
    }

    fn shard(&self, index: usize) -> String {
        shard(&self.snapshot_writer, self.snapshot, index)
    }
}

fn key(writer: &str, name: &str) -> String {
    if writer.is_empty() {
        name.into()
    } else {
        format!("{writer}/{name}")
    }
}

fn shard(writer: &str, epoch: u64, index: usize) -> String {
    key(writer, &format!("snapshot-{epoch}-{index}.mud"))
}

#[derive(Serialize, Deserialize)]
pub struct Record {
    pub epoch: u64,
    pub changes: Vec<String>,
    pub reply: Value,
}

pub struct Store {
    backend: Box<dyn Backend>,
    head: Head,
}

fn write(backend: &mut dyn Backend, key: &str, value: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    let mut tmp = backend.stage()?;
    tmp.write_all(&crc32fast::hash(&bytes).to_le_bytes())?;
    tmp.write_all(&bytes)?;
    backend.put(key, tmp)
}

fn read<T: DeserializeOwned>(mut file: File, key: &str) -> io::Result<T> {
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    if data.len() < 4 || data[..4] != crc32fast::hash(&data[4..]).to_le_bytes() {
        return Err(io::Error::other(format!("bad checksum: {key}")));
    }
    Ok(serde_json::from_slice(&data[4..])?)
}

fn checksum(file: &mut File) -> io::Result<u32> {
    file.rewind()?;
    let mut hash = crc32fast::Hasher::new();
    let mut buf = [0; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    file.rewind()?;
    Ok(hash.finalize())
}

impl Store {
    pub fn open(path: PathBuf, workers: usize, adapter: Option<&OsStr>) -> io::Result<Self> {
        let (mut backend, current) = backend::open(path, adapter)?;
        let head: Head = if let Some(file) = current {
            read(file, "CURRENT")?
        } else {
            let head = Head {
                version: VERSION,
                workers,
                epoch: 0,
                snapshot: 0,
                checksums: vec![],
                writers: BTreeMap::new(),
                snapshot_writer: String::new(),
            };
            write(backend.as_mut(), "CURRENT", &head)?;
            head
        };
        head.validate(workers, backend.writer())?;
        Ok(Self { backend, head })
    }

    pub fn snapshot(&self) -> u64 {
        self.head.snapshot
    }

    pub fn epoch(&self) -> u64 {
        self.head.epoch
    }

    pub fn read_batch(&mut self, epoch: u64) -> io::Result<Record> {
        let key = self.head.journal(epoch);
        let record: Record = read(self.backend.get(&key)?, &key)?;
        if record.epoch != epoch || record.reply["epoch"] != epoch {
            return Err(io::Error::other("wrong journal epoch"));
        }
        Ok(record)
    }

    pub fn publish(&mut self, record: &Record) -> io::Result<()> {
        let writer = self.backend.writer();
        if !writer.is_empty()
            && self.head.writers.values().next_back().map(String::as_str) != Some(writer)
        {
            self.head.writers.insert(record.epoch, writer.to_owned());
        }
        write(
            self.backend.as_mut(),
            &self.head.journal(record.epoch),
            record,
        )?;
        self.head.epoch = record.epoch;
        write(self.backend.as_mut(), "CURRENT", &self.head)
    }

    pub fn restore(&mut self, peers: &mut [Peer]) -> io::Result<u64> {
        for (i, crc) in self.head.checksums.iter().enumerate() {
            let mut file = self.backend.get(&self.head.shard(i))?;
            if checksum(&mut file)? != *crc {
                return Err(io::Error::other(format!(
                    "checkpoint mismatch on shard {i}"
                )));
            }
            peers[i].import(&mut file)?;
        }
        Ok(self.head.snapshot)
    }

    pub fn checkpoint(&mut self, peers: &mut [Peer]) -> io::Result<()> {
        let epoch = self.head.epoch;
        if self.head.snapshot == epoch {
            return Ok(());
        }
        let writer = self.backend.writer().to_owned();
        let mut checksums = Vec::new();
        for (i, peer) in peers.iter_mut().enumerate() {
            let mut file = self.backend.stage()?;
            peer.export(file.as_file_mut())?;
            checksums.push(checksum(file.as_file_mut())?);
            self.backend.put(&shard(&writer, epoch, i), file)?;
        }
        // Keep the latest request for retry even if it came from an earlier writer.
        let writers = self
            .head
            .writers
            .values()
            .next_back()
            .map(|id| (epoch, id.clone()))
            .into_iter()
            .collect();
        let next = Head {
            version: VERSION,
            workers: peers.len(),
            epoch,
            snapshot: epoch,
            checksums,
            writers,
            snapshot_writer: writer,
        };
        write(self.backend.as_mut(), "CURRENT", &next)?;
        let old = std::mem::replace(&mut self.head, next);
        // Only reclaim objects made unreachable by a successful publication.
        let mut obsolete = (old.snapshot.max(1)..epoch)
            .map(|n| old.journal(n))
            .chain((0..old.checksums.len()).map(|i| old.shard(i)));
        loop {
            let keys: Vec<_> = obsolete.by_ref().take(1000).collect();
            if keys.is_empty() {
                break;
            }
            if let Err(e) = self.backend.remove(&keys) {
                eprintln!("mud-cluster: checkpoint published, cleanup incomplete: {e}");
                break;
            }
        }
        Ok(())
    }
}
