# 03. Identity, groups and chat

Use audited libraries only: Ed25519 signatures, hybrid key agreement (X25519
with ML-KEM-768), authenticated encryption (XChaCha20-Poly1305), BLAKE3 or
SHA-256 hashing, and a PAKE (CPace or SPAKE2) for typed codes. Every signed or encrypted object has a
version and a purpose label.

- **CRY-1** No key, password, nonce or salt is written into the program. Each is
  drawn from the operating system's random source, or derived from one that was.
- **CRY-2** Anything that keeps chat secret uses post-quantum protection:
  agent connections prefer X25519MLKEM768, and keys are sealed to a device with
  X25519 and ML-KEM-768 together, so both must be broken. Signatures stay
  Ed25519 for now (D24).

## Identity

- **ID-1** First run creates a person key and a device key. The person key
  certifies device keys. There are no passwords or accounts.
- **ID-2** Private keys are protected with Windows DPAPI for the current user.
  On Linux they are in files only that user can read (mode 0600), not
  encrypted (A27).
- **ID-3** Each person has a Mumble client certificate, shared by their
  devices, registered on the group's server at first connect so another member
  cannot take their name. Which person a connection belongs to is decided by
  the agent, not by the certificate or the name shown (VOI-8).
- **ID-4** Second device: the first shows a one-time code (expires in 10
  minutes, 5 tries); a PAKE over that code protects the transfer of the person
  key, certificate, group list and settings. Audio device settings stay per
  device.
- **ID-5** Settings and avatar changes sync between a person's own devices.
- **ID-6** Losing every device means a new identity and a new invite.

## Membership

- **GRP-1** A group is a signed, hash-linked log of operations: create, admit,
  add or revoke device, remove, grant or withdraw admin, set policy, create,
  rename or delete a channel, rotate
  key, change the voice setup (HST-11), add or end a stand-by PC (LND-6). The creator's key is the root.
- **GRP-2** Only the creator and admins admit or remove people. Channel changes
  follow CHT-16 instead. The creator
  cannot be removed. Every agent verifies the whole log itself.
- **GRP-3** When admins act while apart, logs merge deterministically, and a
  removal or demotion wins over that person's concurrent actions. If two admins
  remove or demote each other, the longer-standing one wins.
- **GRP-4** At most 25 members.

## Invites

- **INV-1** `mumopolis://join/<data>` holds the group ID, the inviting admin's
  key fingerprint, a random 128-bit single-use secret, an expiry (24 hours by
  default) and current addresses. The app also has a "paste invite" box.
- **INV-2** The newcomer connects, proves the secret and sends their keys and
  chosen name. An admin sees the request with a short comparison code and
  approves or refuses. Nothing about the group is sent before approval.
- **INV-3** If no admin is online the request waits.

  Any admin who is connected can create an invite or approve, whoever hosts. The
  PCs that may host next are told the invite. A newcomer accepts a host that
  proves it knows the invite's secret and shows a group made by the person the
  invite names as its creator.
- **INV-4** Removal revokes all the person's devices, rotates the group key and
  rendezvous secret, and disconnects them. Returning needs a new invite.

## Chat

- **CHT-1** Permanent group channels, private group chats, direct messages and
  temporary room chat all go through agents. Mumble's own text messages are
  disabled in private groups, because the server reads them.
- **CHT-2** Channel messages are signed by the sending device and encrypted with
  the current group key. A new key is made on every removal.
- **CHT-3** Each device numbers its channel messages per channel and links each
  to the previous one. Agents sync by exchanging the latest number held per
  device and channel and sending what is missing. A forged or altered message,
  or a second message with a number already used, is rejected. A gap is allowed,
  because old messages expire.
- **CHT-20** Chat stays the same for everyone whoever hosts. On each connection
  a member and the host compare what they hold and each sends the other what it
  is missing, whichever device wrote it (signatures are checked, CHT-3), along
  with membership changes and pictures. Anything one online member has reaches
  all of them.
- **CHT-4** Every member keeps the full history of group channels, within the
  history limit.
- **CHT-5** New members receive older keys and history, unless an admin turned
  that off; then only from their admission.
- **CHT-6** Direct messages and private group chats are encrypted to each
  recipient's devices, one envelope per person, and are never readable by
  others. Each participant keeps the history.
- **CHT-7** Temporary chat is never written to disk.
- **CHT-8** Pictures and stickers up to 10 MB, stored by content hash,
  encrypted, fetched in pieces. Other kinds of file come later. Received files
  are never opened automatically.
- **CHT-9** Messages are plain text with basic formatting. No HTML, no remote
  images, no link previews. A link shows its full address, and the person is
  asked before it opens.
- **CHT-10** The history limit is one year unless an admin changes it, for
  channels and private group chats. Each person sets their own limit for direct
  messages, also one year by default. A message not yet delivered never
  expires. A removed member's copy cannot be erased.
- **CHT-11** The database is encrypted (SQLCipher) with a random key, itself
  protected like the other private keys (ID-2).
- **CHT-12** Avatars are small re-encoded pictures, stored by every member. One
  picture serves every group unless the person chooses another for a group. The
  client also sets it on the voice server each time it connects, so it follows
  the group to any host.
- **CHT-13** Sealed envelopes: the envelope shows only the recipient, a random
  message ID, its size and the IDs of the encrypted pictures that go with it; the sender's identity and signature are inside the
  encryption. The recipient checks the signature, drops duplicates and returns a
  signed receipt, on which every holder deletes its copy. An envelope is held
  until it is delivered, however long that takes, or its recipient is removed
  from the group. The sender sees "waiting" or "delivered". The host passes a
  copy to every online member, so whoever hosts next can deliver it; each drops
  its copy on seeing the receipt.
- **CHT-14** A PC holds at most 900 MB of waiting messages and their
  pictures for others, across all its groups, a figure its owner can change. A
  member with no room keeps no more copies. When a host is
  full nothing held is deleted: new messages stay on the sender's PC, marked
  "waiting: the host's storage is full", and are sent when there is room.
  A host also takes at most 100 MB per group of uploaded pictures that no
  message shows yet, and forgets them after an hour without their message.
- **CHT-15** A message is shown at most once. Every message has a random ID
  that a device accepts once, remembered also after the message expires.
- **CHT-16** Every group has a channel named "general". The creator can make
  channels, can name members who may, or can let everyone. A channel's maker and
  the creator can rename or delete it. "general" cannot be deleted. Text
  channels are separate from voice rooms.
- **CHT-17** People can edit and delete their own messages. Admins can delete
  anyone's in channels.
- **CHT-18** Replies, reactions, mentions, unread counts and desktop
  notifications.
- **CHT-19** Emoji and stickers, including animated ones, which a person can
  start, stop or turn off. Any member can add a sticker to the group, unless the
  creator turned custom stickers off.

## What this does not protect

Stored group history uses long-lived keys, so someone who steals a member's
unlocked PC can read all of it. A dedicated group protocol such as MLS can be
considered later; it was left out because members are often offline and there
is no central server to order changes.
