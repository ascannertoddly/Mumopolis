# Working on Mumopolis

Read `docs/PLAN.md` first, then the spec for the area you are changing.

- The specs are the source of truth. If code must differ, change the spec and
  `docs/DECISIONS.md` in the same pull request.
- Every requirement has an ID (for example `SEC-12`). Name it in tests.
- Never add a network destination that is not listed in spec 08, "Outbound
  connections".
- Never log message text, keys, invite secrets or full IP addresses.
- Do not write your own cryptographic primitives.
- Keep changes to the imported Mumble code small and marked (spec 01).
