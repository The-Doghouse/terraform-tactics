# ADR 0005 — Crafting: salvage drops, a team pouch, recipes as content

**Status:** accepted · **Issue:** #591

## Context
The owner asked for "a full crafting system, with material drops" (Dec 2026). The game
already has weapons, crates and boons as content, deterministic small-body physics
(`tt_sim::body`), a per-team ammo table, and instant utilities that are not shots (#363).
"Material" already means a terrain material (`MaterialId`, §5.1), so the crafting kind
needs another name in code.

## Decision
- **Naming.** In code and content the crafting materials are **salvage** (`SalvageId`,
  `content/salvage/`). Players see "materials". (Compare moles and worms, §22.)
- **Salvage is content:** `content/salvage/<id>.ron` holds `Salvage(id, name, icon,
  rarity)`. The shipped set is scrap, powder, wire and crystal, plus theme kinds (ice
  shard, lava rock, alien alloy). It is in the content hash. `SalvageId` indexes the
  id-sorted table, like `WeaponId`.
- **Recipes are content:** `content/recipes/<id>.ron` holds `Recipe(id, name, inputs: {
  salvage: count }, output)`. The v1 outputs reuse what the sim already does:
  - `Ammo(weapon, count)`: adds to the team's ammo;
  - `Heal(hp)`: heals the active mole and cures poison;
  - `Shield(factor, turns)`: the team shield (#363);
  - `Boon(CrateSpy | ExtraTime)`.

  Upgrades that change the next shot ("+damage") come later, as one new output and its
  handler. The validator checks that inputs and outputs name loaded ids and that counts
  are 1–99.
- **Drops happen in the sim,** on their own RNG stream (`rng_domains::SALVAGE`), so turning
  crafting on or off never shifts weapon spread or crates. Sources:
  - **Craters:** each explosion samples the terrain it removes (a fixed grid of points
    inside the crater, before the carve) and rolls once per sampled material class. Rock
    gives stone and crystal, girders and metal give scrap, ice gives ice shards, lava rock
    gives lava rock. Chance scales with crater area × `crafting.dropRate`.
  - **Objects and wrecks:** a barrel drops powder, a mine wire and powder, a vehicle wreck
    scrap and a chance of a rare kind.
  - **Fallen moles:** one drops `crafting.deathDrop` units drawn from its team's pouch
    (taken out of the pouch), so the pouch can be fought over.
  - **Crates:** `CrateContents::Salvage(id, n)`, weighted like the other crate kinds.
- **Drops are bodies.** A new arena, `World::drops`, holds `Drop { salvage, count, body }`.
  Drops fly, bounce and rest using `tt_sim::body`, and sink in the sea. Any living mole
  that touches one collects it for its team (`SimEvent::SalvageCollected`). Drops never
  hold Settle or the Interlude, and a match keeps at most `MAX_DROPS` (64); past that the
  oldest is removed.
- **Pouch:** `Team::salvage`, a `Vec<u16>` indexed by `SalvageId` and capped at 99 per
  kind. It is part of the state and the checksum. A scheme can grant starting salvage.
- **Crafting is a command:** `Command::Craft { recipe }`, instant and not a shot. It is
  valid only for the team whose turn it is, in Ready, Aim or Retreat while its mole can
  act, at most `crafting.perTurn` times a turn, and only when the pouch holds every input.
  An invalid craft is ignored at no cost; the UI explains why from a read-only
  `World::recipe_status`, so no refusal is silent (§11.4). A valid one spends the inputs,
  applies the output and emits `SimEvent::Crafted`. The command is appended to `Command`,
  so old replays still decode. `PROTOCOL_VERSION` is bumped.
- **Scheme:** a `crafting` section: `enabled`, `dropRate` (0–5), `deathDrop`, `perTurn`,
  `recipes` (empty means all), `startingSalvage`, `crateSalvageChance`. It is on in
  `intermediate`, `shopper` and `crazy_crates`, and off in `pro`, `artillery`, `beginner`
  and scheme-less matches. Off means no drops, no pouch use and no Craft tab.
- **API:** salvage and recipes are content kinds with the usual CRUD, validate and schema
  routes (§13.3, a `kind_api!` line each).
- **Presentation:** drops draw as small glinting icons that bob at rest. The weapon pane
  (#588) gets a Craft tab listing recipes, inputs owned against needed, and what is
  craftable now (lit). The HUD shows the pouch, and pickups show floaters and a sound.
- **AI:** it crafts when a recipe's output scores above its best shot and stays within
  budget. That is a separate issue.

## Consequences
- One sim bump for drops, pouch and command together, with fixtures regenerated. Content
  gains two kinds, so the content hash moves.
- `SalvageId`s shift when salvage is added, as `WeaponId`s do. Fixtures that record
  `Craft` must be regenerated, not re-blessed.
- Hidden information: every client simulates the whole pouch, so pouches are not secret.
  They are shown openly in the HUD anyway (§12.6).
- The work splits into sub-issues: content and scheme; sim drops, pouch and command;
  presentation and UI; AI; API kinds.
