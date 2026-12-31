//! One ordered, exclusive session per shard. No shared server or listener.
use mud_cluster_protocol::{receive, send, transfer, Reply, Request, VERSION};
use std::fs::File;
use std::io::{self, BufReader};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

pub struct Peer {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Peer {
    pub fn spawn(host: Option<&str>) -> io::Result<Self> {
        let mut command = if let Some(host) = host {
            if host.is_empty()
                || host.starts_with('-')
                || !host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"@._-:".contains(&b))
            {
                return Err(io::Error::other("expected an SSH host or config alias"));
            }
            let mut ssh = Command::new("ssh");
            ssh.args([
                "-T",
                "-oBatchMode=yes",
                "-oStrictHostKeyChecking=yes",
                "-oServerAliveInterval=15",
                "-oServerAliveCountMax=2",
                "--",
                host,
                "mud-cluster",
                "worker",
            ]);
            ssh
        } else {
            let mut local = Command::new(std::env::current_exe()?);
            local.arg("worker");
            local
        };
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut peer = Self {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
        };
        peer.send(&Request::Hello(VERSION))?;
        if peer.receive()?.map_err(io::Error::other)? != VERSION {
            return Err(io::Error::other("incompatible worker version"));
        }
        Ok(peer)
    }

    pub fn send(&mut self, req: &Request) -> io::Result<()> {
        send(&mut self.input, req)
    }

    pub fn receive(&mut self) -> io::Result<Reply> {
        receive(&mut self.output)?.ok_or_else(|| io::Error::other("worker disconnected"))
    }

    pub fn export(&mut self, file: &mut File) -> io::Result<()> {
        self.send(&Request::Export)?;
        let len = self
            .receive()?
            .map_err(io::Error::other)?
            .as_u64()
            .ok_or_else(|| io::Error::other("invalid checkpoint size"))?;
        transfer(&mut self.output, file, len)?;
        file.sync_all()
    }

    pub fn import(&mut self, file: &mut File) -> io::Result<()> {
        let len = file.metadata()?.len();
        self.send(&Request::Import(len))?;
        transfer(file, &mut self.input, len)?;
        self.receive()?.map_err(io::Error::other)?;
        Ok(())
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
