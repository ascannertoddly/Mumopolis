//! ARC-5 and SEC-6: the client starts the agent and talks to it over its
//! standard input and output, one JSON object per line, so nothing else on the
//! PC can reach it.

use serde::{Deserialize, Serialize};

/// The longest line accepted from the client.
pub const MAX_LINE: usize = 64 * 1024;

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    CreateGroup {
        group_name: String,
        my_name: String,
    },
    Join {
        link: String,
        my_name: String,
    },
    Open {
        group: String,
    },
    Invite {},
    Approve {
        device: String,
    },
    Refuse {
        device: String,
    },
    Remove {
        person: String,
    },
    SetAdmin {
        person: String,
        admin: bool,
    },
    Chat {
        channel: u32,
        text: String,
    },
    Leave {
        group: String,
    },
    /// Try the host again now, or look at the router again.
    Retry {},
    /// Turn the Cloudflare tunnel of the hosted group on or off. `install`
    /// says the person agreed to have Cloudflare's program installed (CON-9).
    Tunnel {
        on: bool,
        #[serde(default)]
        install: bool,
    },
    Quit {},
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupSummary {
    pub group: String,
    pub name: String,
    pub hosting: bool,
    /// People waiting to be let into a group we host that is out of view.
    pub waiting: u32,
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

/// How friends outside the home can reach a host.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Network {
    /// The UDP port friends connect to.
    pub port: u16,
    /// This PC's home network address, empty if unknown.
    pub local_address: String,
    /// The address the internet sees, empty if unknown.
    pub public_address: String,
    /// "opened", "closed", "not_needed" or "off".
    pub router: String,
    /// Why the router is closed.
    pub problem: String,
    pub second_router: bool,
    /// We reached ourselves at the outside address.
    pub self_test_passed: bool,
    /// Someone connected from outside the home.
    pub friend_reached: bool,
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
    /// Sent while hosting, whenever what we know changes.
    Network(Network),
    /// The list of groups changed. `open` is the one in use, if any.
    Groups {
        groups: Vec<GroupSummary>,
        open: Option<String>,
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
    /// The hosted group's Cloudflare tunnel: "off", "missing" (the program is
    /// not installed), "installing", "starting", "on" or "failed".
    Tunnel {
        state: String,
        /// Why it failed, in plain words. With "on", "unconfirmed" means the
        /// tunnel's name could not yet be seen in public DNS.
        detail: String,
    },
    Error {
        message: String,
    },
}
