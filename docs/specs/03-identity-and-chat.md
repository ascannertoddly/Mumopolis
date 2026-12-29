# 03. Identity, groups and chat

Use audited libraries only: Ed25519 signatures, X25519 key agreement,
XChaCha20-Poly1305 encryption, BLAKE3 or SHA-256 hashing, and a PAKE (CPace or
SPAKE2) for typed codes. Every signed or encrypted object has a version and a
purpose label.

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
  add or revoke device, remove, grant or withdraw admin, set policy, rotate
  key, change the voice setup (HST-11), add or end a stand-by PC (LND-6). The creator's key is the root.
- **GRP-2** Only the creator and admins admit or remove people. The creator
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

  Until host records can be shared (M3), only the hosting PC creates invites,
  because a newcomer checks the host against the inviter's key. Any admin who
  is connected can approve.
- **INV-4** Removal revokes all the person's devices, rotates the group key and
  rendezvous secret, and disconnects them. Returning needs a new invite.

## Chat

- **CHT-1** Permanent group channels, temporary channel chat and direct
  messages all go through agents. Mumble's own text messages are disabled in
  private groups, because the server reads them.
- **CHT-2** Group messages are signed by the sending device and encrypted with
  the current group key. A new key is made on every removal.
- **CHT-3** Each device numbers its messages and links each to the previous
  one. Agents sync by exchanging the latest number held per device and sending
  what is missing. Forged, altered or out-of-chain messages are rejected.
- **CHT-4** Every member keeps the full history of group channels.
- **CHT-5** New members receive older keys and history, unless an admin turned
  that off; then only from their admission.
- **CHT-6** Direct messages are encrypted to the recipient's and sender's
  devices, which keep the history. If the recipient is offline, other members'
  devices hold a sealed copy until it can be delivered (CHT-13).
- **CHT-7** Temporary chat is never written to disk.
- **CHT-8** Images and files up to 10 MB, stored by content hash, encrypted,
  fetched in pieces. Received files are never opened automatically.
- **CHT-9** Messages are plain text with basic formatting. No HTML, no remote
  images, no automatic link previews.
- **CHT-10** Admins may set a limit by age or size; agents then delete older
  messages. History is otherwise kept. A removed member's copy cannot be
  erased.
- **CHT-11** The database is encrypted (SQLCipher) with a key protected by
  DPAPI.
- **CHT-12** Avatars are small re-encoded images, stored by every member.
- **CHT-13** Sealed copies: the envelope shows only the recipient, a random
  message ID, size and expiry; the sender's identity and signature are inside
  the encryption. Members pass envelopes on during normal sync. The recipient
  checks the signature, drops duplicates and returns a signed receipt, on which
  holders delete their copies. Envelopes expire after 30 days, with a per-person
  storage cap on holders. Removed members are not given new envelopes. The
  sender sees "waiting" or "delivered". If no member is ever online in between,
  delivery still needs both people online.

## What this does not protect

Stored group history uses long-lived keys, so someone who steals a member's
unlocked PC can read all of it. A dedicated group protocol such as MLS can be
considered later; it was left out because members are often offline and there
is no central server to order changes.
