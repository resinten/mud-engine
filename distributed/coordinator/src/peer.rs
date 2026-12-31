//! One ordered, exclusive session per worker. No shared server or listener.
use crate::placement::Routing;
use mud_cluster_protocol::{receive, send, send_group, transfer, Reply, Request, VERSION};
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
            .env_remove("MUD_CLUSTER_TOKEN")
            .env_remove("MUD_CLUSTER_READ_TOKEN")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut peer = Self {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
        };
        send(&mut peer.input, &Request::Hello(VERSION))?;
        if peer.receive()?.map_err(io::Error::other)? != VERSION {
            return Err(io::Error::other("incompatible worker version"));
        }
        Ok(peer)
    }

    fn send(&mut self, id: usize, req: &Request) -> io::Result<()> {
        send(&mut self.input, &[(id, req)])
    }

    fn receive(&mut self) -> io::Result<Reply> {
        receive(&mut self.output)?.ok_or_else(|| io::Error::other("worker disconnected"))
    }

    fn export(&mut self, id: usize, file: &mut File) -> io::Result<()> {
        self.send(id, &Request::Export)?;
        let len = self
            .receive()?
            .map_err(io::Error::other)?
            .as_u64()
            .ok_or_else(|| io::Error::other("invalid checkpoint size"))?;
        transfer(&mut self.output, file, len)
    }

    fn import(&mut self, id: usize, file: &mut File) -> io::Result<()> {
        let len = file.metadata()?.len();
        self.send(id, &Request::Import(len))?;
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

/// Logical partition IDs determine routing and snapshot keys. The physical
/// worker for each ID can change without renumbering any partition.
pub struct Fleet {
    workers: Vec<Peer>,
    owners: Vec<usize>,
    pub routing: Routing,
}

impl Fleet {
    pub fn new(workers: Vec<Peer>, owners: Vec<usize>, routing: Routing) -> io::Result<Self> {
        let mut fleet = Self {
            workers,
            owners,
            routing,
        };
        fleet.validate(&fleet.owners).map_err(io::Error::other)?;
        for reply in fleet.round(&Request::Create)? {
            reply.map_err(io::Error::other)?;
        }
        Ok(fleet)
    }

    pub fn len(&self) -> usize {
        self.owners.len()
    }
    pub fn count(&self) -> usize {
        self.workers.len()
    }
    pub fn owners(&self) -> &[usize] {
        &self.owners
    }

    pub fn validate(&self, plan: &[usize]) -> Result<(), String> {
        if plan.len() != self.routing.len() || plan.iter().any(|&w| w >= self.count()) {
            return Err(format!(
                "expected {} worker IDs in 0..{}",
                self.routing.len(),
                self.count()
            ));
        }
        Ok(())
    }

    pub fn one(&mut self, id: usize, req: &Request) -> io::Result<Reply> {
        let worker = &mut self.workers[self.owners[id]];
        worker.send(id, req)?;
        worker.receive()
    }

    pub fn round(&mut self, req: &Request) -> io::Result<Vec<Reply>> {
        self.batch((0..self.len()).map(|id| (id, req)))
    }

    // Send one group per active worker before waiting. Keep only one group
    // outstanding per pipe, including when a large broadcast needs splitting.
    // Always drain rejected stages before sending abort.
    pub fn batch<'a>(
        &mut self,
        requests: impl Iterator<Item = (usize, &'a Request)>,
    ) -> io::Result<Vec<Reply>> {
        let mut groups = vec![Vec::new(); self.count()];
        let mut replies = Vec::new();
        for (id, req) in requests {
            groups[self.owners[id]].push((replies.len(), id, req));
            replies.push(None);
        }
        let mut pending = Vec::with_capacity(self.count());
        while groups.iter().any(|group| !group.is_empty()) {
            for (index, group) in groups.iter().enumerate() {
                if group.is_empty() {
                    continue;
                }
                let count = send_group(
                    &mut self.workers[index].input,
                    group.iter().map(|&(_, id, req)| (id, req)),
                )?;
                pending.push((index, count));
            }
            for (index, count) in pending.drain(..) {
                for (position, _, _) in groups[index].drain(..count) {
                    replies[position] = Some(self.workers[index].receive()?);
                }
            }
        }
        Ok(replies.into_iter().map(Option::unwrap).collect())
    }

    pub fn export(&mut self, id: usize, file: &mut File) -> io::Result<()> {
        self.workers[self.owners[id]].export(id, file)
    }

    pub fn import(&mut self, id: usize, file: &mut File) -> io::Result<()> {
        self.workers[self.owners[id]].import(id, file)
    }

    // A new dedicated partition starts on the worker that already holds its
    // rows. Import the smaller shared parent first to free space for it.
    pub fn promote(&mut self, routing: Routing) -> io::Result<Vec<usize>> {
        let mut affected = std::collections::BTreeSet::new();
        for id in self.len()..routing.len() {
            let parent = routing.parent(id, &self.routing);
            self.owners.push(self.owners[parent]);
            self.one(id, &Request::Create)?.map_err(io::Error::other)?;
            affected.extend([parent, id]);
        }
        self.routing = routing;
        Ok(affected.into_iter().collect())
    }

    // Caller has verified a durable checkpoint at the live epoch. Release
    // outgoing worlds first, including for swaps between two nearly full VMs.
    pub fn reassign(&mut self, plan: Vec<usize>) -> io::Result<Vec<usize>> {
        let moved: Vec<_> = (0..self.len())
            .filter(|&id| plan[id] != self.owners[id])
            .collect();
        for reply in self.batch(moved.iter().map(|&id| (id, &Request::Release)))? {
            reply.map_err(io::Error::other)?;
        }
        self.owners = plan;
        for reply in self.batch(moved.iter().map(|&id| (id, &Request::Create)))? {
            reply.map_err(io::Error::other)?;
        }
        Ok(moved)
    }
}
