//! ARC-5 and SEC-6: the client starts the agent and talks to it over its
//! standard input and output, one JSON object per line, so nothing else on the
//! PC can reach it.

use serde::{Deserialize, Serialize};

use crate::talk::{Conversation, MessageView, Picture, Sticker};

/// The longest line accepted from the client: room for a pasted 10 MB picture.
pub const MAX_LINE: usize = 14 * 1024 * 1024;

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
    /// Let an admin move hosting to this person's PC (HST-5).
    MoveHost {
        person: String,
    },
    /// HST-1 to HST-3: this PC's choices about hosting. Only what is set
    /// changes; an upload figure of zero forgets the one entered.
    HostingSettings {
        #[serde(default)]
        never_host: Option<bool>,
        #[serde(default)]
        testing: Option<bool>,
        #[serde(default)]
        upload_mbit: Option<f32>,
    },
    /// Turn the Cloudflare tunnel of the hosted group on or off. `install`
    /// says the person agreed to have Cloudflare's program installed (CON-9).
    Tunnel {
        on: bool,
        #[serde(default)]
        install: bool,
    },

    // Permanent chat (spec 03). A `conversation` is as `Conversations` names it.
    Messages {
        conversation: String,
        /// Only those before this row.
        #[serde(default)]
        before: Option<i64>,
    },
    Say {
        conversation: String,
        text: String,
        /// The row of the message answered.
        #[serde(default)]
        reply_to: Option<i64>,
    },
    /// A picture from a file, or pasted as Base64.
    SendPicture {
        conversation: String,
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        data: Option<String>,
        #[serde(default)]
        caption: String,
        #[serde(default)]
        reply_to: Option<i64>,
    },
    /// One of the group's stickers, or one that came with the app.
    SendSticker {
        conversation: String,
        #[serde(default)]
        sticker: Option<String>,
        #[serde(default)]
        path: Option<String>,
        /// One drawn by the client, as Base64.
        #[serde(default)]
        data: Option<String>,
    },
    Edit {
        row: i64,
        text: String,
    },
    Delete {
        row: i64,
    },
    React {
        row: i64,
        emoji: String,
        on: bool,
    },
    MarkRead {
        conversation: String,
    },
    /// Start a direct conversation.
    Direct {
        person: String,
    },
    StartChat {
        name: String,
        people: Vec<String>,
    },
    CreateChannel {
        name: String,
    },
    RenameChannel {
        conversation: String,
        name: String,
    },
    DeleteChannel {
        conversation: String,
    },
    ChannelMakers {
        everyone: bool,
        people: Vec<String>,
    },
    CustomStickers {
        on: bool,
    },
    History {
        days: u32,
        share_with_new: bool,
    },
    /// Settings of this PC.
    MySettings {
        #[serde(default)]
        direct_days: Option<u32>,
        #[serde(default)]
        held_limit_mb: Option<u32>,
    },
    /// Ask for a picture's bytes.
    Picture {
        id: String,
    },
    AddSticker {
        name: String,
        path: String,
    },
    RemoveSticker {
        sticker: String,
    },
    /// CHT-12: this person's picture, everywhere or only in this group. No
    /// path removes it; for one group that means using the usual one again.
    Avatar {
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        this_group: bool,
    },
    Quit {},
}

/// What may be changed in the open group, and this PC's chat settings.
#[derive(Debug, Clone, Serialize)]
pub struct ChatSettings {
    pub history_days: u32,
    pub share_history: bool,
    pub everyone_makes_channels: bool,
    pub channel_makers: Vec<String>,
    pub may_make_channels: bool,
    pub custom_stickers: bool,
    pub admin: bool,
    pub creator: bool,
    pub hosting: bool,
    pub direct_days: u32,
    pub held_limit_mb: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct PersonPicture {
    pub person: String,
    pub picture: Picture,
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
        /// Whose PC is hosting now; empty while none is reached.
        host: String,
        members: Vec<MemberInfo>,
    },
    /// This PC's hosting choices and what it has measured (spec 04).
    Hosting {
        never_host: bool,
        testing: bool,
        /// What the person entered, or 0.
        upload_mbit: f32,
        /// What was measured, if nothing was entered, or 0.
        measured_mbit: f32,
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
    /// The open group's conversations, after every change.
    Conversations {
        conversations: Vec<Conversation>,
        settings: ChatSettings,
    },
    Messages {
        conversation: String,
        before: Option<i64>,
        messages: Vec<MessageView>,
        more: bool,
    },
    /// One message was added or changed. `new` marks someone else's that has
    /// just arrived.
    Message {
        message: MessageView,
        new: bool,
    },
    MessageGone {
        row: i64,
    },
    /// A conversation that was asked for is ready to show.
    Opened {
        conversation: String,
    },
    /// A picture that was not here has arrived.
    PictureReady {
        id: String,
    },
    /// A picture, written out again for display (SEC-10).
    PictureData {
        id: String,
        data: String,
    },
    Stickers {
        stickers: Vec<Sticker>,
    },
    /// Who in the group has a picture of themselves.
    Avatars {
        people: Vec<PersonPicture>,
    },
    /// This person's picture for the open group, to set on the voice server
    /// too. Empty if none.
    MyAvatar {
        data: String,
        this_group: bool,
    },
}
