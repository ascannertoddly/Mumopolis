//! VOI-8: what the voice server is told: the group's members with their roles,
//! and which member each connection to it belongs to. Members never say who
//! they are; this comes from the device keys the agents have already checked.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use mumo_core::membership::State;
use serde::Serialize;

#[derive(Serialize, Default)]
struct Listed {
    owner: String,
    members: BTreeMap<String, Member>,
    /// Our source port for each connection to the server, to the person.
    connections: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct Member {
    name: String,
    admin: bool,
}

/// Its name in the server's own folder, where the server runs.
pub const FILE: &str = "roster.json";

/// The file Mumble's server reads.
pub struct Roster {
    path: PathBuf,
    listed: Mutex<Listed>,
}

impl Roster {
    pub fn create(dir: &Path, group: &State) -> std::io::Result<Arc<Self>> {
        let roster = Self {
            path: dir.join(FILE),
            listed: Mutex::default(),
        };
        roster.update(group)?;
        Ok(Arc::new(roster))
    }

    /// The members or their roles may have changed.
    pub fn update(&self, group: &State) -> std::io::Result<()> {
        let mut listed = self.listed.lock().unwrap_or_else(PoisonError::into_inner);
        listed.owner = hex::encode(group.creator);
        listed.members = group
            .members
            .iter()
            .map(|(person, m)| {
                let member = Member {
                    name: m.name.clone(),
                    admin: m.admin,
                };
                (hex::encode(person), member)
            })
            .collect();
        self.write(&listed)
    }

    /// A connection from `port` carries this person's voice, for as long as
    /// the answer is kept.
    pub fn attach(self: &Arc<Self>, port: u16, person: &str) -> std::io::Result<Attached> {
        let mut listed = self.listed.lock().unwrap_or_else(PoisonError::into_inner);
        listed
            .connections
            .insert(port.to_string(), person.to_owned());
        self.write(&listed)?;
        Ok(Attached {
            roster: self.clone(),
            port,
        })
    }

    /// Replaced whole, so that the server never reads half of it.
    fn write(&self, listed: &Listed) -> std::io::Result<()> {
        let new = self.path.with_extension("new");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(&new)?
            .write_all(&serde_json::to_vec(listed)?)?;
        // Windows refuses while the server has the old one open, which is
        // only for a moment.
        let mut tries = 0;
        loop {
            match std::fs::rename(&new, &self.path) {
                Err(_) if tries < 50 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(10));
                }
                done => return done,
            }
        }
    }
}

/// One connection's entry, removed when it ends.
pub struct Attached {
    roster: Arc<Roster>,
    port: u16,
}

impl Drop for Attached {
    fn drop(&mut self) {
        let roster = &self.roster;
        let mut listed = roster.listed.lock().unwrap_or_else(PoisonError::into_inner);
        listed.connections.remove(&self.port.to_string());
        // A left-over entry is replaced when the port is used again.
        let _ = roster.write(&listed);
    }
}
