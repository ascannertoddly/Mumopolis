# 09. Lending a PC to friends

Lets a friend's PC host a group its owner is not in, so that the group can
still talk when none of its members can host. It is a fallback: a member who
can host is always chosen first (HST-4).

## Who counts as a friend

- **LND-1** A friend is someone who is in a group with you. A friend of a
  friend is in a group with one of your friends but in none with you. There is
  no separate friend list, but you can block a person from using your PC.

## Two permissions, both needed

- **LND-2** The PC's owner chooses who may use it for groups the owner is not
  in: nobody, friends (default), or friends and friends of friends. "Nobody"
  turns lending off. Groups the owner is in are not affected.
- **LND-3** Each group's admins choose which non-members may host it: none,
  friends of members (default), or also friends of friends of members.
- **LND-4** The first-run wizard and group creation show these two choices in
  plain words.

## Standing by

- **LND-5** A PC must be set up while a member is online with it, not when it
  is first needed. Any member whose friend allows lending can ask that PC to
  stand by, within LND-3. The creator and admins do not need to be online.
- **LND-6** The stand-by entry is signed by the member who asked and by the
  lent PC, and kept in the group log. The owner, that member or an admin can end
  it at any time. It also ends if that member is removed, or if either
  permission no longer covers it.
- **LND-7** The owner sees every group that uses their PC, who asked, and how
  much upload it takes, and can stop any of them. They are told when a new one
  is added.
- **LND-8** A group keeps at most 3 stand-by PCs.

## Friends of friends

- **LND-9** The friend in the middle introduces the two sides. Their agent
  passes the request only if the far PC allows friends of friends, and never
  lists their friends to anyone. Introductions stop there: a friend of a friend
  cannot pass it on.
- **LND-10** It is two-way: you can ask to use a friend of a friend's PC only
  while your own PC is lent to friends of friends. A PC that cannot host (not
  reachable, HST-3) still counts.
- **LND-11** Off by default, on both sides.

## What a lent PC can and cannot do

- **LND-12** It gets a host key, which opens the voice setup and the list of
  members' names and device keys, so it can let members in. It never gets the
  chat keys. It keeps no chat history and holds no sealed direct messages.
- **LND-13** Voice is not end to end encrypted, so the owner of a lent PC could
  listen, by changing the server program. The group is warned: where admins
  choose who may host, and before joining and while in voice on a lent PC, for
  example "Hosted by Sam's PC. Sam is not in this group and could listen."
- **LND-14** The owner can also see members' names and IP addresses, which room
  each is in, and when they talk. The group's members can see the owner's IP
  address. Both permission screens say this.
- **LND-15** A lent PC could refuse service, or ignore permissions and bans
  while it hosts. It cannot admit anyone to the group or give them its keys.
  Members see that the host is not a member, and whose friend it is.
- **LND-16** When a member can host again, hosting moves back to a member once
  nobody is talking, or after 10 minutes at most.

## Risks left to the owner

Lending uses upload and shows the owner's IP address to people they may not
know, especially with friends of friends. The settings screen says this.
