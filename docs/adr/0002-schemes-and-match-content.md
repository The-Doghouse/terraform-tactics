# ADR 0002 — Schemes resolve into a hashed "match content"; replays carry the scheme

**Status:** accepted · **Issue:** #34

## Context
§7.4 and §14 define schemes. A scheme holds rules plus weapon overrides, which resolve in
the order base → theme → scheme → lobby into one flat `WeaponTable`. Peers must hash that
table and refuse to start on a mismatch. §15 says a replay header contains the scheme. The
sim reads only `&Content` and `World::rules`, and `WeaponId` is an index into the
id-sorted weapon table.

## Decision
- **Authoring only.** `tt_content::scheme::Scheme` is plain `f64` data. Every section
  defaults, so presets are sparse, and RON uses `implicit_some` for the all-optional
  overrides. Only the parts the sim reads become fixed point (`SchemeRules`).
- **Overrides apply to the authoring form.** Each `WeaponOverride` layer is applied to the
  `WeaponDef`s with `f64` arithmetic. The result is validated by the normal weapon validator
  and resolved once through the single decimal→fixed conversion. IEEE-754 binary64 with
  round-to-nearest is identical on every supported target, and Rust never contracts
  `a * b + c` into an FMA implicitly, so this is deterministic.
- **Match content.** `Content::for_match(scheme, lobby)` returns a `Content` with the
  overridden table and a `MatchScheme`: the definition, lobby layer, rules and scheme hash.
  The scheme hash is FNV-1a-128 over postcard of (scheme, lobby, resolved table). The sim
  takes `Rules::for_content(content)` and folds the scheme hash into the seed. Overrides
  never add or remove weapons, so `WeaponId`s are the same in every scheme.
- **Replays.** Format 3 headers carry `scheme` and `lobby`. `tt_replay::match_content`
  rebuilds the match content and refuses it if the hash differs. That is the §7.4
  match-start check, and lockstep's handshake (#49) can reuse it. Format 2 files still read,
  as scheme-less matches.
- **No scheme** means the built-in defaults, exactly as before.

## Consequences
- Anything that steps a world must use the match content. `verify`, `record` and `rebless`
  take the base content and derive it themselves.
- Scheme sections whose systems haven't landed (crates, environment, vehicles, AI,
  sudden death, most of misc) are validated and hashed, but not read yet. Each system's
  issue wires its own section.
- Adding a weapon still shifts `WeaponId`s, so fixtures that record `SelectWeapon` must be
  regenerated, not re-blessed (see AGENTS.md §7.3).
