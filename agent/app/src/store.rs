//! What the agent keeps on disk. Everything secret goes through a `Protector`
//! (SEC-5); temporary chat is never stored (CHT-7).

use std::fs;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context};
use mumo_core::crypto;
use mumo_core::identity::Identity;
use mumo_core::membership::{GroupId, SignedOp};
use mumo_core::wire::Successor;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::stats::Stats;

/// Encrypts data so that only this user on this PC can read it. Windows uses
/// DPAPI (ID-2); elsewhere file permissions are the protection.
pub trait Protector: Send + Sync {
    fn protect(&self, plain: &[u8]) -> anyhow::Result<Vec<u8>>;
    fn unprotect(&self, stored: &[u8]) -> anyhow::Result<Vec<u8>>;
}

pub struct FilePermissions;

impl Protector for FilePermissions {
    fn protect(&self, plain: &[u8]) -> anyhow::Result<Vec<u8>> {
        Ok(plain.to_vec())
    }
    fn unprotect(&self, stored: &[u8]) -> anyhow::Result<Vec<u8>> {
        Ok(stored.to_vec())
    }
}

/// ID-2: Windows' data protection, tied to the signed-in user.
#[cfg(windows)]
pub struct Dpapi;

#[cfg(windows)]
impl Protector for Dpapi {
    fn protect(&self, plain: &[u8]) -> anyhow::Result<Vec<u8>> {
        Ok(mumo_windows::protect(plain)?)
    }
    fn unprotect(&self, stored: &[u8]) -> anyhow::Result<Vec<u8>> {
        Ok(mumo_windows::unprotect(stored)?)
    }
}

/// The protection this system offers.
pub fn system_protector() -> Box<dyn Protector> {
    #[cfg(windows)]
    return Box::new(Dpapi);
    #[cfg(not(windows))]
    Box::new(FilePermissions)
}

/// An invite this host has handed out (SEC-3).
#[derive(Clone, Serialize, Deserialize)]
pub struct IssuedInvite {
    pub secret: [u8; 16],
    pub expires: u64,
    /// The device that first used it. Nobody else may after that.
    pub used_by: Option<[u8; 32]>,
}

/// What is kept about who hosts a group, beside the group file, so that older
/// group files still open.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Handoff {
    /// The newest term seen (HST-6).
    pub term: u64,
    /// This PC was the last to host, as far as it knows.
    pub hosted: bool,
    /// HST-18: who hosts next.
    pub next: Vec<Successor>,
    /// HST-19: when hosting was last moved for trouble, in Unix seconds.
    pub moved: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Group {
    pub id: GroupId,
    /// Empty until an admin has approved us.
    pub ops: Vec<SignedOp>,
    pub my_name: String,
    pub hosting: bool,
    /// Who to expect as the host, and where.
    pub host_person: [u8; 32],
    pub host_addresses: Vec<SocketAddr>,
    pub invites: Vec<IssuedInvite>,
    pub server_password: String,
    /// The secret of the invite we are joining with.
    pub joining: Option<[u8; 16]>,
}

pub struct Store {
    dir: PathBuf,
    protector: Box<dyn Protector>,
}

impl Store {
    pub fn open(dir: &Path, protector: Box<dyn Protector>) -> anyhow::Result<Self> {
        fs::create_dir_all(dir.join("groups")).context("could not create the data folder")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self {
            dir: dir.to_owned(),
            protector,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn write(&self, path: &Path, plain: &[u8]) -> anyhow::Result<()> {
        let data = self.protector.protect(plain)?;
        let temporary = path.with_extension("new");
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&temporary)?;
        file.write_all(&data)?;
        file.sync_all()?;
        fs::rename(temporary, path)?;
        Ok(())
    }

    fn read(&self, path: &Path) -> anyhow::Result<Zeroizing<Vec<u8>>> {
        Ok(Zeroizing::new(self.protector.unprotect(&fs::read(path)?)?))
    }

    /// ID-1: made on first run.
    pub fn identity(&self) -> anyhow::Result<Identity> {
        let path = self.dir.join("identity.key");
        if path.exists() {
            let bytes = self.read(&path)?;
            if let Ok(identity) = crypto::decode(&bytes, 8 * 1024) {
                return Ok(identity);
            }
            // Made before M2: keep the person and add the new key.
            let identity = Identity::upgrade(&bytes).context("the key file is damaged")?;
            self.write(&path, &Zeroizing::new(crypto::encode(&identity)))?;
            return Ok(identity);
        }
        let identity = Identity::generate();
        self.write(&path, &Zeroizing::new(crypto::encode(&identity)))?;
        Ok(identity)
    }

    /// CHT-11: the key of the chat database, random, made on first run and
    /// protected like the identity.
    pub fn chat_key(&self) -> anyhow::Result<Zeroizing<[u8; 32]>> {
        let path = self.dir.join("chat.key");
        if !path.exists() {
            ensure!(
                !self.dir.join("chat.db").exists(),
                "the key of the chat database is missing"
            );
            self.write(&path, Zeroizing::new(crypto::random::<32>()).as_slice())?;
        }
        let bytes = self.read(&path)?;
        let key: [u8; 32] = bytes
            .as_slice()
            .try_into()
            .context("the key of the chat database is damaged")?;
        Ok(Zeroizing::new(key))
    }

    /// The UDP port this PC uses: random the first time, then remembered
    /// (CON-3).
    pub fn port(&self) -> anyhow::Result<u16> {
        let path = self.dir.join("port");
        if let Some(port) = fs::read_to_string(&path).ok().and_then(|s| s.parse().ok()) {
            return Ok(port);
        }
        let random = u16::from_be_bytes(crypto::random());
        let port = 20_000 + random % 20_000;
        fs::write(path, port.to_string())?;
        Ok(port)
    }

    /// The port a hosted group listens on, kept from run to run. The first
    /// group gets this PC's port; each further one gets its own, so that they
    /// can all run at once (HST-12).
    pub fn group_port(&self, id: &GroupId) -> anyhow::Result<u16> {
        let read = |dir: PathBuf| fs::read_to_string(dir.join("port")).ok()?.parse().ok();
        if let Some(port) = read(self.group_dir(id)) {
            return Ok(port);
        }
        let main = self.port()?;
        let taken = self
            .groups()
            .iter()
            .any(|g| g.id != *id && read(self.group_dir(&g.id)) == Some(main));
        let port = if taken {
            20_000 + u16::from_be_bytes(crypto::random()) % 20_000
        } else {
            main
        };
        let dir = self.group_dir(id);
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("port"), port.to_string())?;
        Ok(port)
    }

    pub fn group_dir(&self, id: &GroupId) -> PathBuf {
        self.dir.join("groups").join(hex::encode(id))
    }

    pub fn save_group(&self, group: &Group) -> anyhow::Result<()> {
        let dir = self.group_dir(&group.id);
        fs::create_dir_all(&dir)?;
        self.write(
            &dir.join("group.dat"),
            &Zeroizing::new(crypto::encode(group)),
        )
    }

    pub fn group(&self, id: &GroupId) -> anyhow::Result<Group> {
        let bytes = self.read(&self.group_dir(id).join("group.dat"))?;
        crypto::decode(&bytes, 64 * 1024 * 1024).context("the group file is damaged")
    }

    pub fn groups(&self) -> Vec<Group> {
        let Ok(entries) = fs::read_dir(self.dir.join("groups")) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|e| hex::decode(e.file_name().to_str()?).ok()?.try_into().ok())
            .filter_map(|id| self.group(&id).ok())
            .collect()
    }

    pub fn handoff(&self, id: &GroupId) -> Handoff {
        self.read(&self.group_dir(id).join("handoff.dat"))
            .ok()
            .and_then(|bytes| crypto::decode(&bytes, 64 * 1024).ok())
            .unwrap_or_default()
    }

    pub fn set_handoff(&self, id: &GroupId, handoff: &Handoff) -> anyhow::Result<()> {
        self.write(
            &self.group_dir(id).join("handoff.dat"),
            &crypto::encode(handoff),
        )
    }

    /// HST-11: the copy of the voice rooms that another host sent, for when
    /// this PC hosts.
    pub fn set_rooms(&self, id: &GroupId, rooms: &[u8]) -> anyhow::Result<()> {
        let dir = self.group_dir(id);
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("rooms.received"), rooms)?;
        Ok(())
    }

    /// What this PC knows of its own connection (HST-2).
    pub fn stats(&self) -> Stats {
        self.read(&self.dir.join("stats.dat"))
            .ok()
            .and_then(|bytes| crypto::decode(&bytes, 64 * 1024).ok())
            .unwrap_or_default()
    }

    pub fn save_stats(&self, stats: &Stats) -> anyhow::Result<()> {
        self.write(&self.dir.join("stats.dat"), &crypto::encode(stats))
    }

    /// Whether the person wants a tunnel while hosting this group. These two
    /// are kept beside the group file, so that older group files still open.
    pub fn tunnel_wanted(&self, id: &GroupId) -> bool {
        self.group_dir(id).join("tunnel").is_file()
    }

    pub fn set_tunnel_wanted(&self, id: &GroupId, wanted: bool) -> anyhow::Result<()> {
        let path = self.group_dir(id).join("tunnel");
        if wanted {
            fs::write(path, "")?;
        } else if path.is_file() {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    /// The last known tunnel of the host of a group we joined.
    pub fn host_tunnel(&self, id: &GroupId) -> Option<String> {
        let bytes = self.read(&self.group_dir(id).join("host-tunnel")).ok()?;
        let name = std::str::from_utf8(&bytes).ok()?;
        mumo_core::invite::valid_tunnel(name).then(|| name.to_owned())
    }

    pub fn set_host_tunnel(&self, id: &GroupId, name: Option<&str>) -> anyhow::Result<()> {
        let path = self.group_dir(id).join("host-tunnel");
        match name {
            Some(name) => self.write(&path, name.as_bytes())?,
            None if path.is_file() => fs::remove_file(path)?,
            None => {}
        }
        Ok(())
    }

    pub fn delete_group(&self, id: &GroupId) -> anyhow::Result<()> {
        Ok(fs::remove_dir_all(self.group_dir(id))?)
    }
}
