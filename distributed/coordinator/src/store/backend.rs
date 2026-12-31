//! A backend owns storage and publication. The coordinator owns the data format.
//! Only CURRENT can change once an object is visible to a reader.
use mud_cluster_protocol::{receive, send};
use serde_json::{json, Value};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use tempfile::{NamedTempFile, TempDir};

pub(super) trait Backend {
    fn writer(&self) -> &str;
    fn stage(&self) -> io::Result<NamedTempFile>;
    fn get(&mut self, key: &str) -> io::Result<File>;
    fn put(&mut self, key: &str, file: NamedTempFile) -> io::Result<()>;
    fn remove(&mut self, keys: &[String]) -> io::Result<()>;
}

type Opened = (Box<dyn Backend>, Option<File>);

pub(super) fn open(path: PathBuf, adapter: Option<&OsStr>) -> io::Result<Opened> {
    let uri = path.to_str().unwrap_or_default();
    if let Some(program) = adapter {
        if uri.is_empty() {
            return Err(io::Error::other("adapter state URI must be UTF-8"));
        }
        Plugin::open(program, uri)
    } else if uri.starts_with("s3://") {
        Plugin::open(OsStr::new("mud-state-s3"), uri)
    } else if uri.contains("://") || uri.starts_with("s3:") {
        Err(io::Error::other(
            "unknown state URI, specify --state-adapter PROGRAM",
        ))
    } else {
        Local::open(path)
    }
}

struct Local {
    dir: PathBuf,
    _lock: File,
}

impl Local {
    fn open(dir: PathBuf) -> io::Result<Opened> {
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
        let head = if current.try_exists()? {
            Some(File::open(current)?)
        } else {
            for item in fs::read_dir(&dir)? {
                if item?.file_name() != "LOCK" {
                    return Err(io::Error::other(
                        "missing CURRENT in nonempty state directory",
                    ));
                }
            }
            None
        };
        Ok((Box::new(Self { dir, _lock: lock }), head))
    }
}

impl Backend for Local {
    fn writer(&self) -> &str {
        "" // Keep the original filenames under the exclusive directory lock.
    }

    fn stage(&self) -> io::Result<NamedTempFile> {
        NamedTempFile::new_in(&self.dir)
    }

    fn get(&mut self, key: &str) -> io::Result<File> {
        File::open(self.dir.join(key))
    }

    fn put(&mut self, key: &str, file: NamedTempFile) -> io::Result<()> {
        file.as_file().sync_all()?;
        file.persist(self.dir.join(key)).map_err(|e| e.error)?;
        #[cfg(unix)]
        File::open(&self.dir)?.sync_all()?;
        Ok(())
    }

    fn remove(&mut self, keys: &[String]) -> io::Result<()> {
        for key in keys {
            fs::remove_file(self.dir.join(key))?;
        }
        Ok(())
    }
}

// One long-lived subprocess per coordinator. Private files carry the bytes,
// avoiding JSON/base64 copies of large snapshots and per-batch SDK startup.
struct Plugin {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    scratch: TempDir,
    writer: String,
}

impl Plugin {
    fn open(program: &OsStr, uri: &str) -> io::Result<Opened> {
        let scratch = tempfile::tempdir()?;
        if scratch.path().to_str().is_none() {
            return Err(io::Error::other(
                "state adapter requires a UTF-8 temp directory",
            ));
        }
        let mut child = Command::new(program)
            .env_remove("MUD_CLUSTER_TOKEN")
            .env_remove("MUD_CLUSTER_READ_TOKEN")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| {
                io::Error::other(format!("cannot start state adapter {program:?}: {e}"))
            })?;
        let mut plugin = Self {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            scratch,
            writer: String::new(),
        };
        let file = plugin.stage()?;
        let response = plugin.call(json!({
            "op":"open", "version":1, "uri":uri, "file":file.path()
        }))?;
        let writer = response["writer"].as_str().unwrap_or_default();
        if response["version"] != 1 || !valid_id(writer) {
            return Err(io::Error::other("invalid state adapter handshake"));
        }
        plugin.writer = writer.into();
        let current = match response["exists"].as_bool() {
            Some(true) => Some(file.into_file()),
            Some(false) => None,
            None => return Err(io::Error::other("missing adapter state flag")),
        };
        Ok((Box::new(plugin), current))
    }

    fn call(&mut self, request: Value) -> io::Result<Value> {
        send(&mut self.input, &request)?;
        let reply: Value = receive(&mut self.output)?
            .ok_or_else(|| io::Error::other("state adapter disconnected"))?;
        if reply["ok"] != true {
            let reason = reply["error"].as_str().unwrap_or("invalid response");
            return Err(io::Error::other(format!("state adapter: {reason}")));
        }
        Ok(reply)
    }
}

pub(super) fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

impl Backend for Plugin {
    fn writer(&self) -> &str {
        &self.writer
    }

    fn stage(&self) -> io::Result<NamedTempFile> {
        NamedTempFile::new_in(self.scratch.path())
    }

    fn get(&mut self, key: &str) -> io::Result<File> {
        let file = self.stage()?;
        self.call(json!({"op":"get", "key":key, "file":file.path()}))?;
        Ok(file.into_file())
    }

    fn put(&mut self, key: &str, file: NamedTempFile) -> io::Result<()> {
        let op = if key == "CURRENT" { "publish" } else { "put" };
        self.call(json!({"op":op, "key":key, "file":file.path()}))?;
        Ok(())
    }

    fn remove(&mut self, keys: &[String]) -> io::Result<()> {
        self.call(json!({"op":"remove", "keys":keys}))?;
        Ok(())
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
