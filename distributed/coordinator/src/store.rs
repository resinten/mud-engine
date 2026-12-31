//! CURRENT is the sole publication point. Workers have no durable identity.
//! Local stores lock the directory. Remote writers use distinct object names
//! and compare-and-swap CURRENT so a losing writer cannot overwrite live data.
mod backend;
mod split;

use crate::peer::Fleet;
use backend::Backend;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::PathBuf;

// Independent of the private worker wire protocol.
const VERSION: u32 = 1;

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Durability {
    #[default]
    Journal,
    Checkpoint,
}

#[derive(Serialize, Deserialize)]
struct Head {
    // Manifests written before the policy existed always journaled.
    #[serde(default)]
    durability: Durability,
    // Prevent an ETag from reverting to a prior value after a deliberate rewind.
    #[serde(default)]
    rewinds: u64,
    version: u32,
    // Version 1 called the logical partition count "workers".
    #[serde(rename = "workers")]
    partitions: usize,
    epoch: u64,
    snapshot: u64,
    checksums: Vec<u32>,
    // A valid BinaryV1 file includes its own CRC. CRC over the whole
    // codeword is a constant, so also bind each ID to the payload CRC.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    payload_crcs: Vec<u32>,
    // One range per writer since the last checkpoint, not one entry per batch.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    writers: BTreeMap<u64, String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    snapshot_writer: String,
}

impl Head {
    fn validate(&self, partitions: usize, expand: bool, writer: &str) -> io::Result<()> {
        if self.version != VERSION
            || !(1..=256).contains(&self.partitions)
            || (self.partitions != partitions
                && (!expand || !partitions.is_multiple_of(self.partitions)))
            || (!self.payload_crcs.is_empty() && self.payload_crcs.len() != self.checksums.len())
            || self.snapshot > self.epoch
            || self.checksums.len()
                != if self.snapshot == 0 {
                    0
                } else {
                    self.partitions
                }
        {
            return Err(io::Error::other(
                "incompatible state version, worker count or checkpoint (pass --partitions with the saved count or a multiple to expand)",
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
    pub durability: Durability,
    initialized: bool,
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

fn payload_crc(file: &mut File) -> io::Result<u32> {
    file.seek(std::io::SeekFrom::End(-4))?;
    let mut trailer = [0; 4];
    file.read_exact(&mut trailer)?;
    file.rewind()?;
    Ok(u32::from_le_bytes(trailer))
}

impl Store {
    pub fn open(
        path: PathBuf,
        partitions: usize,
        expand: bool,
        adapter: Option<&OsStr>,
        requested: Option<Durability>,
    ) -> io::Result<Self> {
        let (backend, current) = backend::open(path, adapter)?;
        let initialized = current.is_some();
        let head: Head = if let Some(file) = current {
            read(file, "CURRENT")?
        } else {
            Head {
                durability: if backend.writer().is_empty() {
                    Durability::Journal
                } else {
                    Durability::Checkpoint
                },
                rewinds: 0,
                version: VERSION,
                partitions,
                epoch: 0,
                snapshot: 0,
                checksums: vec![],
                payload_crcs: vec![],
                writers: BTreeMap::new(),
                snapshot_writer: String::new(),
            }
        };
        head.validate(partitions, expand, backend.writer())?;
        let durability = requested.unwrap_or(head.durability);
        let mut store = Self {
            backend,
            head,
            durability,
            initialized,
        };
        if durability == Durability::Journal {
            store.initialize()?;
        }
        Ok(store)
    }

    // On first publication reserve an empty generation before uploading
    // anything. An interrupted first snapshot can then be retried safely.
    fn initialize(&mut self) -> io::Result<()> {
        if !self.initialized {
            self.head.durability = self.durability;
            write(self.backend.as_mut(), "CURRENT", &self.head)?;
            self.initialized = true;
        }
        Ok(())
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
        if self.durability == Durability::Checkpoint {
            return Ok(());
        }
        self.head.durability = self.durability;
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

    pub fn restore(&mut self, peers: &mut Fleet) -> io::Result<u64> {
        let all: Vec<_> = (0..peers.len()).collect();
        self.restore_selected(peers, &all)?;
        Ok(self.head.snapshot)
    }

    pub fn restore_selected(&mut self, peers: &mut Fleet, selected: &[usize]) -> io::Result<()> {
        let old = self.head.partitions;
        let mut wanted = vec![false; peers.len()];
        for &id in selected {
            wanted[id] = true;
        }
        for (i, crc) in self.head.checksums.iter().enumerate() {
            if !wanted.iter().skip(i).step_by(old).any(|&v| v) {
                continue;
            }
            let mut file = self.backend.get(&self.head.shard(i))?;
            if checksum(&mut file)? != *crc
                || (!self.head.payload_crcs.is_empty()
                    && payload_crc(&mut file)? != self.head.payload_crcs[i])
            {
                return Err(io::Error::other(format!(
                    "checkpoint mismatch on shard {i}"
                )));
            }
            if old == peers.len() {
                peers.import(i, &mut file)?;
            } else {
                split::restore(file, i, old, &wanted, peers)?;
            }
        }
        Ok(())
    }

    pub fn checkpoint(&mut self, peers: &mut Fleet, latest: &Record) -> io::Result<()> {
        let epoch = latest.epoch;
        if self.head.snapshot == epoch {
            return Ok(());
        }
        self.initialize()?;
        let writer = self.backend.writer().to_owned();
        let mut checksums = Vec::new();
        let mut payload_crcs = Vec::new();
        for i in 0..peers.len() {
            let mut file = self.backend.stage()?;
            peers.export(i, file.as_file_mut())?;
            checksums.push(checksum(file.as_file_mut())?);
            payload_crcs.push(payload_crc(file.as_file_mut())?);
            self.backend.put(&shard(&writer, epoch, i), file)?;
        }
        // Checkpoint-only mode saves just the retry record at the durable cut.
        let mut writers = BTreeMap::new();
        if epoch > self.head.epoch {
            write(
                self.backend.as_mut(),
                &key(&writer, &format!("batch-{epoch}")),
                latest,
            )?;
            if !writer.is_empty() {
                writers.insert(epoch, writer.clone());
            }
        } else if let Some(id) = self.head.writers.values().next_back() {
            writers.insert(epoch, id.clone());
        }
        let next = Head {
            durability: self.durability,
            rewinds: self.head.rewinds,
            version: VERSION,
            partitions: peers.len(),
            epoch,
            snapshot: epoch,
            checksums,
            payload_crcs,
            writers,
            snapshot_writer: writer,
        };
        write(self.backend.as_mut(), "CURRENT", &next)?;
        let old = std::mem::replace(&mut self.head, next);
        // Only the previously durable suffix exists. Never enumerate skipped
        // in-memory epochs when reclaiming a checkpoint-only generation.
        let end = old.epoch.min(epoch - 1);
        self.reclaim(
            (old.snapshot.max(1)..=end)
                .map(|n| old.journal(n))
                .chain((0..old.checksums.len()).map(|i| old.shard(i))),
        );
        Ok(())
    }

    // Called only after all workers and the saved retry record were restored.
    // In checkpoint-only mode there is normally no published suffix to remove.
    pub fn rewind(&mut self) -> io::Result<()> {
        let snapshot = self.head.snapshot;
        if self.head.epoch == snapshot {
            return Ok(());
        }
        let mut writers = BTreeMap::new();
        if let Some(id) = self.head.writers.get(&snapshot) {
            writers.insert(snapshot, id.clone());
        }
        let next = Head {
            durability: self.durability,
            rewinds: self
                .head
                .rewinds
                .checked_add(1)
                .ok_or_else(|| io::Error::other("rewind count exhausted"))?,
            version: VERSION,
            partitions: self.head.partitions,
            epoch: snapshot,
            snapshot,
            checksums: self.head.checksums.clone(),
            payload_crcs: self.head.payload_crcs.clone(),
            writers,
            snapshot_writer: self.head.snapshot_writer.clone(),
        };
        write(self.backend.as_mut(), "CURRENT", &next)?;
        let old = std::mem::replace(&mut self.head, next);
        self.reclaim((snapshot + 1..=old.epoch).map(|n| old.journal(n)));
        Ok(())
    }

    fn reclaim(&mut self, mut obsolete: impl Iterator<Item = String>) {
        loop {
            let keys: Vec<_> = obsolete.by_ref().take(1000).collect();
            if keys.is_empty() {
                break;
            }
            if let Err(e) = self.backend.remove(&keys) {
                eprintln!("mud-cluster: state published, cleanup incomplete: {e}");
                break;
            }
        }
    }
}
