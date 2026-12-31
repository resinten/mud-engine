//! Single-writer recovery. CURRENT is the sole publication point. Workers
//! have no durable identity. Never recover from a partial generation.
use crate::peer::Peer;
use mud_cluster_protocol::VERSION;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize)]
struct Head {
    version: u32,
    workers: usize,
    epoch: u64,
    snapshot: u64,
    checksums: Vec<u32>,
}

#[derive(Serialize, Deserialize)]
pub struct Record {
    pub epoch: u64,
    pub changes: Vec<String>,
    pub reply: Value,
}

pub struct Store {
    dir: PathBuf,
    head: Head,
    _lock: File,
}

fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    let _ = path;
    Ok(())
}

fn write(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    let parent = path.parent().unwrap();
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(&crc32fast::hash(&bytes).to_le_bytes())?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    sync_dir(parent)
}

fn read<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
    let data = fs::read(path)?;
    if data.len() < 4 || data[..4] != crc32fast::hash(&data[4..]).to_le_bytes() {
        return Err(io::Error::other(format!(
            "bad checksum: {}",
            path.display()
        )));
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
    pub fn open(dir: PathBuf, workers: usize) -> io::Result<Self> {
        fs::create_dir_all(&dir)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("LOCK"))?;
        lock.try_lock()
            .map_err(|e| io::Error::other(format!("cannot lock state directory: {e}")))?;
        let current = dir.join("CURRENT");
        let head: Head = if current.try_exists()? {
            read(&current)?
        } else {
            for item in fs::read_dir(&dir)? {
                if item?.file_name() != "LOCK" {
                    return Err(io::Error::other(
                        "missing CURRENT in nonempty state directory",
                    ));
                }
            }
            let head = Head {
                version: VERSION,
                workers,
                epoch: 0,
                snapshot: 0,
                checksums: vec![],
            };
            write(&current, &head)?;
            head
        };
        if head.version != VERSION
            || head.workers != workers
            || head.snapshot > head.epoch
            || head.checksums.len() != if head.snapshot == 0 { 0 } else { workers }
        {
            return Err(io::Error::other(
                "incompatible state version, worker count or checkpoint",
            ));
        }
        Ok(Self {
            dir,
            head,
            _lock: lock,
        })
    }

    fn path(&self, epoch: u64, shard: usize) -> PathBuf {
        self.dir.join(format!("snapshot-{epoch}-{shard}.mud"))
    }

    fn journal(&self, epoch: u64) -> PathBuf {
        self.dir.join(format!("batch-{epoch}"))
    }

    pub fn snapshot(&self) -> u64 {
        self.head.snapshot
    }

    pub fn epoch(&self) -> u64 {
        self.head.epoch
    }

    pub fn read_batch(&self, epoch: u64) -> io::Result<Record> {
        let record: Record = read(&self.journal(epoch))?;
        if record.epoch != epoch || record.reply["epoch"] != epoch {
            return Err(io::Error::other("wrong journal epoch"));
        }
        Ok(record)
    }

    pub fn publish(&mut self, record: &Record) -> io::Result<()> {
        write(&self.journal(record.epoch), record)?;
        self.head.epoch = record.epoch;
        write(&self.dir.join("CURRENT"), &self.head)
    }

    pub fn restore(&self, peers: &mut [Peer]) -> io::Result<u64> {
        for (i, crc) in self.head.checksums.iter().enumerate() {
            let mut file = File::open(self.path(self.head.snapshot, i))?;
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
        let old = self.head.snapshot;
        let epoch = self.head.epoch;
        if old == epoch {
            return Ok(());
        }
        let mut checksums = Vec::new();
        for (i, peer) in peers.iter_mut().enumerate() {
            let mut file = tempfile::NamedTempFile::new_in(&self.dir)?;
            peer.export(file.as_file_mut())?;
            checksums.push(checksum(file.as_file_mut())?);
            file.persist(self.path(epoch, i)).map_err(|e| e.error)?;
        }
        sync_dir(&self.dir)?;
        self.head.snapshot = epoch;
        self.head.checksums = checksums;
        write(&self.dir.join("CURRENT"), &self.head)?;
        // Only the published generation is authoritative. Keep its last
        // request and result so a lost acknowledgement can be retried.
        for n in old.max(1)..epoch {
            let _ = fs::remove_file(self.journal(n));
        }
        if old != 0 {
            for i in 0..peers.len() {
                let _ = fs::remove_file(self.path(old, i));
            }
        }
        Ok(())
    }
}
