# Depth roadmap (December 2026)

The owner's note: the game lacks depth, variety, chaos and replayability, and players need
reasons to pursue more than one strategy. This is the assessment and the plan; the issues
carry the detail.

## Where we are

The moment-to-moment game is strong (movement, knockback, the rope, the Reckoning, debris,
pouring sand, presentation). Very little of it changes what a player decides. A turn is
"the biggest safe blast on the nearest enemy".

- **Roster:** about 47 of the ~80 weapon files explode, nearly all at 20–75 damage and
  26–60 px. The free grenade (50 / 48 px) beats the limited sticky bomb (45 / 44) and
  matches the homing missile (50 / 46). Six elemental weapons, thin statuses; fire and
  materials don't interact (no flammable or conductive flag in `tt-terrain`).
- **Position:** an infinite rope plus teleports, jetpacks and parachutes put any mole
  anywhere every turn. Structures are presentation only, and the only win condition is
  elimination.
- **Chaos is off:** `Environment::default()` is disabled and only `blast_zone` enables it.
  Crate rate is 0.3, object density 0.15, and five of six vehicles in `intermediate` come
  only through a 15% roll on a 30% crate.
- **Teams are identical:** a name, mole names and a hat. No loadouts, drafts or asymmetry.
- **Crafting** is a second crate stream: 13 of 17 recipes mint ammo for weapons already
  owned, and salvage comes passively.
- **Variety:** Quick Match is always wildlands against the AI, presets are numeric tweaks,
  nothing persists, AI levels differ only by error.
- **Tempo:** the 15-minute clock is the only escalation; turn 2 and turn 12 offer the same
  options.

## Pillars

1. Every weapon is a verb.
2. Ground worth fighting for.
3. A battlefield that reacts.
4. An economy of tradeoffs.
5. No two matches alike, and a reason to return.

## Plan (impact per effort)

**First five:** #687 (a living battlefield by default), #525 (measure strategy
diversity), #688 (role pass), #689 (elements react), #532 (match modifiers).

Then: #690 (Quick Match deals three battles), #691 (doctrines), #692 (deployables), #693
(crafting 2.0), #694 (contested caches), #526 and #531 (objectives and modes, with #530 and
#560), #695 (escalation in three acts), #696 (set pieces), #524 (signature weapons,
against the role table), #533 (profile, mastery, feats), #535 (AI personas with #508),
#697 (the Expedition run mode).

## Guard rails

- Every new system has a visible tell: range rings, telegraphs, the pouch on the team bar.
  No hidden modifiers.
- Reactions (fire, conduction, sentries) have budgets and fixed order, like the liquid CA,
  and never hold Settle.
- Doctrines and mods stay bounded copies in the weapon table.
- Unlocks are cosmetic; asymmetry comes from doctrines open to everyone.
- No more blast variants: new weapons fill a missing role.
- Warlike tone (#673, #671); original names and designs.
- Measure with #525 before and after tuning.
