//! ARC-5 and SEC-6: the client starts the agent and talks to it over its
//! standard input and output, one JSON object per line, so nothing else on the
//! PC can reach it.

use serde::{Deserialize, Serialize};

/// The longest line accepted from the client.
pub const MAX_LINE: usize = 64 * 1024;

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    CreateGroup { group_name: String, my_name: String },
    Join { link: String, my_name: String },
    Open { group: String },
    Invite {},
    Approve { device: String },
    Refuse { device: String },
    Remove { person: String },
    SetAdmin { person: String, admin: bool },
    Chat { channel: u32, text: String },
    Leave { group: String },
    Quit {},
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupSummary {
    pub group: String,
    pub name: String,
    pub hosting: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemberInfo {
    pub person: String,
    pub name: String,
    pub admin: bool,
    pub creator: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PendingInfo {
    pub device: String,
    pub name: String,
    pub code: String,
}

#[derive(Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Ready {
        groups: Vec<GroupSummary>,
    },
    /// The open group's members, after every change.
    Group {
        group: String,
        name: String,
        me: String,
        hosting: bool,
        members: Vec<MemberInfo>,
    },
    /// Connect the Mumble client here. The server's certificate must match.
    Voice {
        address: String,
        port: u16,
        password: String,
        server_certificate: String,
    },
    Invite {
        link: String,
        expires: u64,
    },
    /// Sent when we start hosting: the UDP port, and whether the router
    /// agreed to forward it.
    Network {
        port: u16,
        router_opened: bool,
    },
    /// Read this code to the admin who is approving you (INV-2).
    Waiting {
        code: String,
    },
    Pending {
        people: Vec<PendingInfo>,
    },
    Chat {
        from: String,
        name: String,
        channel: u32,
        sent: u64,
        text: String,
    },
    Connecting {},
    /// Why something is failing, in plain words (VOI-3).
    Offline {
        reason: String,
    },
    Removed {},
    Error {
        message: String,
    },
}
