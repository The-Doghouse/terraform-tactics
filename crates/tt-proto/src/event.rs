//! Simulation events: the one-way channel from the sim to render/audio/telemetry (§4.6).
//!
//! The sim pushes these; it never reads them back, and they are not part of the checksum.
//! The headless server drops them for free.

use crate::ids::{
    CrateId, MaterialId, ObjectId, ProjectileId, RecipeId, SalvageId, TeamId, VehicleId, WeaponId,
    WormId,
};
use crate::IVec2;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

/// Most points one [`SimEvent::GrainsPoured`] carries.
pub const MAX_POUR_POINTS: usize = 12;
use tt_fixed::{Fx, Vec2Fx};

/// What caused damage (for kill feed, speech banks and stats).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DamageSource {
    /// A weapon, fired by a worm (if known).
    Weapon {
        /// The weapon.
        weapon: WeaponId,
        /// Who fired it.
        by: Option<WormId>,
    },
    /// Fall damage.
    Fall,
    /// Drowning: it reached the sea, wherever (past the map's sides too, #584).
    Drown,
    /// It left the world without reaching water (#584): out of the bottom of a map with no
    /// sea, or thrown far past a side.
    OffMap,
    /// Environmental event or hazardous material (lava, acid).
    Environment,
    /// Sudden death.
    SuddenDeath,
    /// Poison ticking at the start of a turn.
    Poison,
    /// Crushed by falling terrain (#520).
    Crush,
}

/// Most points a [`SimEvent::Reacted`] carries.
pub const MAX_REACTION_POINTS: usize = 32;

/// An element's reaction with the world (#689).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Reaction {
    /// Fire burned wood away (and may have spread).
    Burn,
    /// Fire melted ice or snow into water.
    Melt,
    /// Water put a flame out.
    Quench,
    /// A freeze iced water over.
    Freeze,
    /// Lightning ran through water and metal.
    Conduct,
}

/// Category of a speech line; speech banks (`content/teams/*/speech.ron`) map cues to clips.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub enum SpeechCue {
    /// Start of this worm's turn.
    TurnStart,
    /// Fired a weapon.
    Fire,
    /// Took damage.
    Hurt,
    /// Damaged an enemy.
    Hit,
    /// Hurt a teammate.
    FriendlyFire,
    /// Missed everything.
    Miss,
    /// About to die / dying.
    Death,
    /// Team won.
    Victory,
    /// Turn timer running low.
    Hurry,
    /// Thrown by a big hit (#517): a scream.
    Flung,
    /// Drowning (#517): a gurgle.
    Drowning,
    /// Killed an enemy mole (#517).
    Kill,
    /// Collected a crate (#517).
    CrateGet,
}

/// What a [`SimEvent::Ray`] ended on (#511).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RayEnd {
    /// Nothing: it ran its full reach.
    Nothing,
    /// Terrain of this material.
    Terrain(MaterialId),
    /// A mole (its last pierce).
    Worm(WormId),
    /// A map object (mine, barrel).
    Object(ObjectId),
}

/// What a crate holds (§9.1). Part of the shared state: a modified client can peek at it
/// before pickup (§12.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CrateContents {
    /// One use of a weapon.
    Weapon(WeaponId),
    /// Health, HP.
    Health(u16),
    /// Explodes when collected.
    Trap,
    /// A one-off boon (#365): now if collected by the team whose turn it is while it can
    /// still aim, otherwise at that team's next turn.
    Utility(Boon),
    /// Refills the vehicle the collector rides or its lit jetpack, else one jetpack (#365).
    Fuel,
    /// Salvage for the collector's team (ADR 0005): a kind and how many.
    Salvage(SalvageId, u8),
    /// A donor card (#567, `misc.donorCards`): the weapons a fallen team had left, given
    /// to the collector's team. Dropped where that team's last mole fell.
    Donor(TeamId),
}

/// What a utility crate grants (#365).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Boon {
    /// Crate contents show for the rest of the turn (like the crate spy weapon).
    CrateSpy,
    /// [`EXTRA_TIME_S`] more seconds on the turn clock.
    ExtraTime,
}

/// Seconds an `ExtraTime` boon adds to the turn clock.
pub const EXTRA_TIME_S: u32 = 15;

/// A presentation-relevant thing that happened during a tick.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub enum SimEvent {
    /// A turn began.
    TurnStarted {
        /// Active team.
        team: TeamId,
        /// Active worm.
        worm: WormId,
    },
    /// A weapon was fired.
    Fired {
        /// Who fired.
        worm: WormId,
        /// What.
        weapon: WeaponId,
        /// Muzzle position.
        pos: Vec2Fx,
        /// Launch direction (unit vector) scaled by power.
        dir: Vec2Fx,
    },
    /// A hitscan ray or a beam went from `from` to `to` (#511), for tracers, beams and the
    /// puff where it stopped. Presentation only: the weapon's effects run at its hit points
    /// as before, and nothing reads this back.
    Ray {
        /// The weapon that fired it.
        weapon: WeaponId,
        /// Where it starts (the muzzle, or the beam's source).
        from: Vec2Fx,
        /// Where it ends: what stopped it, or its full reach.
        to: Vec2Fx,
        /// What it ended on.
        end: RayEnd,
    },
    /// A plane flies over to deliver an air strike (#662): presentation draws it from
    /// `from` moving `vel` px per tick (level) until it leaves the map; the sim drops the
    /// bodies as it passes.
    PlanePass {
        /// The strike's weapon.
        weapon: WeaponId,
        /// Where the plane is on this tick.
        from: Vec2Fx,
        /// Its velocity, px per tick.
        vel: Vec2Fx,
    },
    /// A projectile was spawned (for trails/sprites).
    ProjectileSpawned {
        /// The projectile.
        id: ProjectileId,
        /// Weapon it belongs to.
        weapon: WeaponId,
    },
    /// A homing projectile locked on and lit its motor (#500).
    HomingLocked {
        /// The projectile.
        id: ProjectileId,
        /// Where it was.
        pos: Vec2Fx,
    },
    /// A team changed its fuse or bounce setting (#491).
    SettingChanged {
        /// The team.
        team: TeamId,
    },
    /// A team took back a charging shot (#491).
    ChargeCancelled {
        /// The team.
        team: TeamId,
    },
    /// A worm swinging on a rope knocked into another and sent it flying (#489).
    Bumped {
        /// The worm knocked away.
        worm: WormId,
        /// Point of contact.
        pos: Vec2Fx,
        /// Swing speed at contact, px/tick.
        speed: Fx,
    },
    /// A projectile bounced off terrain.
    Bounced {
        /// The projectile.
        id: ProjectileId,
        /// Contact point.
        pos: Vec2Fx,
        /// Impact speed (for sound volume).
        speed: Fx,
        /// What it bounced off (#651): the terrain's material, a mole, an object, or
        /// `Nothing` (a vehicle). Presentation only, like `Ray::end`.
        on: RayEnd,
    },
    /// An explosion (drives particles, light, shake, sound).
    Explosion {
        /// Centre.
        pos: Vec2Fx,
        /// Damage radius in pixels.
        radius: Fx,
        /// Screen-shake strength.
        shake: Fx,
        /// The weapon whose blast it is, if any (#514, #512): sound and look by weapon.
        /// Presentation only.
        weapon: Option<WeaponId>,
    },
    /// A flame came to rest on the ground (#513), for the scorch it leaves. Presentation
    /// only: nothing reads it back.
    FireLanded {
        /// Where it stuck.
        pos: Vec2Fx,
    },
    /// Terrain was removed (craters) — for debris particles; dirty chunks come from terrain.
    TerrainCarved {
        /// Centre.
        center: IVec2,
        /// Radius in pixels.
        radius: u16,
    },
    /// A mole digging with a tool (#669) ate further in: reported every few ticks while it
    /// digs, and once more when it stops (`done`). For sparks, spoil, flame and the tool's
    /// sound.
    Dug {
        /// Who digs.
        worm: WormId,
        /// With what.
        weapon: WeaponId,
        /// The face, px.
        at: Vec2Fx,
        /// Which way it digs, a unit vector.
        dir: Vec2Fx,
        /// It stopped.
        done: bool,
    },
    /// Sand or snow poured this tick (#521): where grains fell or slid, a sample, for
    /// streams of grains and a hiss.
    GrainsPoured {
        /// Points grains moved to, world px (at most [`MAX_POUR_POINTS`]).
        points: Vec<IVec2>,
        /// What poured.
        material: MaterialId,
        /// Grains that moved in all.
        moved: u32,
    },
    /// An element reacted with the world (#689): fire burned wood or melted ice and snow,
    /// water put a flame out, a freeze iced water over, or lightning ran through water and
    /// metal. `points` samples where (at most [`MAX_REACTION_POINTS`]); for a conduction,
    /// the path it took.
    Reacted {
        /// What happened.
        kind: Reaction,
        /// Where, world px.
        points: Vec<IVec2>,
        /// Moles it hurt (conduction).
        hit: u8,
    },
    /// A falling body of terrain hit the ground hard (#520): dust, rubble, a thump.
    DebrisLanded {
        /// The middle of its underside.
        pos: Vec2Fx,
        /// Its mass, pixels.
        pixels: u32,
        /// How fast it hit, px/tick.
        speed: Fx,
        /// It broke into pieces.
        shattered: bool,
    },
    /// A worm took damage.
    Damaged {
        /// Victim.
        worm: WormId,
        /// Amount (whole HP).
        amount: u16,
        /// Cause.
        source: DamageSource,
    },
    /// A worm died.
    Died {
        /// Victim.
        worm: WormId,
        /// Cause.
        source: DamageSource,
    },
    /// Something hit water.
    Splash {
        /// Position.
        pos: Vec2Fx,
        /// Size of the splash.
        strength: Fx,
    },
    /// A crate started parachuting in.
    CrateDropped {
        /// The crate.
        id: CrateId,
        /// Where it starts (above the map).
        pos: Vec2Fx,
    },
    /// A crate was picked up.
    CrateCollected {
        /// The crate.
        id: CrateId,
        /// Who collected it.
        worm: WormId,
        /// What was in it.
        contents: CrateContents,
    },
    /// A mole picked up salvage lying in the world (ADR 0005) for its team.
    SalvageCollected {
        /// Who.
        worm: WormId,
        /// What kind.
        salvage: SalvageId,
        /// How many.
        count: u8,
        /// Where.
        pos: Vec2Fx,
    },
    /// A team crafted a recipe (ADR 0005).
    Crafted {
        /// The team.
        team: TeamId,
        /// The recipe.
        recipe: RecipeId,
    },
    /// A worm entered or left a vehicle.
    VehicleToggled {
        /// The vehicle.
        vehicle: VehicleId,
        /// The worm.
        worm: WormId,
        /// `true` on entry.
        entered: bool,
    },
    /// A worm says something. The team's speech bank (content) picks the actual clip.
    Speech {
        /// Speaker.
        worm: WormId,
        /// What kind of line.
        cue: SpeechCue,
    },
    /// A mine sensed a worm (or a blast) and started its fuse.
    MineTriggered {
        /// The mine.
        id: ObjectId,
        /// Where.
        pos: Vec2Fx,
    },
    /// A triggered mine turned out to be a dud.
    MineDud {
        /// The mine.
        id: ObjectId,
        /// Where.
        pos: Vec2Fx,
    },
    /// A worm was poisoned (or its poison got stronger).
    Poisoned {
        /// Who.
        worm: WormId,
        /// Damage per turn, HP.
        per_turn: u16,
    },
    /// A worm was frozen for some of its turns.
    Frozen {
        /// Who.
        worm: WormId,
        /// Its turns still to skip.
        turns: u32,
    },
    /// A team was dealt its leader card at match start (#715).
    LeaderDealt {
        /// The team.
        team: TeamId,
        /// Its leading mole.
        worm: WormId,
        /// Index of the card in the match's leader pool.
        card: u16,
    },
    /// A launch pad flung a mole (#692).
    Launched {
        /// The pad.
        id: ObjectId,
        /// Who.
        worm: WormId,
        /// The pad's top.
        pos: Vec2Fx,
    },
    /// A sentry fired at the end of a turn (#692); its round is the `Ray` beside it.
    SentryFired {
        /// The sentry.
        id: ObjectId,
        /// Its muzzle.
        from: Vec2Fx,
    },
    /// A supply beacon called this turn's crate down on itself and was used up (#692).
    BeaconCalled {
        /// Where it stood.
        pos: Vec2Fx,
    },
    /// A decoy drew a homing shot onto itself (#692).
    Decoyed {
        /// The shot.
        id: ProjectileId,
        /// The decoy.
        at: Vec2Fx,
    },
    /// A geyser or lava vent will erupt at the end of the coming turn (#730).
    VentRumbling {
        /// Its mouth.
        at: IVec2,
        /// Lava rather than water.
        lava: bool,
    },
    /// A geyser or lava vent erupted (#730).
    VentErupted {
        /// Its mouth.
        at: IVec2,
        /// Lava rather than water.
        lava: bool,
    },
    /// A tree grew a stage (#718).
    TreeGrew {
        /// The top of its crown.
        at: IVec2,
        /// The stage it reached, 1 (sapling) to 4.
        stage: u8,
        /// Pixels it put on.
        pixels: u32,
    },
    /// A mole walked into a warp pipe's mouth (#717); it comes out of `to`.
    PipeEnter {
        /// The mole.
        worm: WormId,
        /// The mouth it went into.
        from: IVec2,
        /// The mouth it will come out of.
        to: IVec2,
    },
    /// A mole came out of a warp pipe (#717).
    PipeExit {
        /// The mole.
        worm: WormId,
        /// The mouth.
        at: IVec2,
    },
    /// A projectile flew through a warp pipe (#717).
    PipeShot {
        /// The mouth it went into.
        from: IVec2,
        /// The mouth it came out of.
        to: IVec2,
    },
    /// A team drafted a weapon (#716): one more round of it.
    Drafted {
        /// The team.
        team: TeamId,
        /// The card it took.
        weapon: WeaponId,
    },
    /// A fallen mole was brought back to life (a leader's Revive, #715).
    Revived {
        /// Who.
        worm: WormId,
        /// Where it stands now.
        at: Vec2Fx,
    },
    /// A gas cloud was laid (#524).
    CloudLaid {
        /// Centre.
        pos: Vec2Fx,
        /// Reach, px.
        radius: Fx,
    },
    /// A gravity well opened (#524); it pulls for `ticks`.
    WellOpened {
        /// Centre.
        pos: Vec2Fx,
        /// Reach, px.
        radius: Fx,
        /// How long it pulls.
        ticks: u32,
    },
    /// A gravity well collapsed (#524).
    WellCollapsed {
        /// Centre.
        pos: Vec2Fx,
    },
    /// A team took a turn boost (#524): `laser` sight, else quick feet.
    Buffed {
        /// The team.
        team: TeamId,
        /// A laser sight (else quick feet).
        laser: bool,
    },
    /// A team's rallying cry: its weapons deal `percent` % damage for the rest of the turn
    /// (#715).
    Rallied {
        /// The team.
        team: TeamId,
        /// Damage multiplier, percent.
        percent: u16,
    },
    /// A worm's shield (team shield, #363) went up or changed: it takes reduced damage
    /// until its team's next `turns` turns have started. `turns: 0` means it's down.
    Shielded {
        /// Who.
        worm: WormId,
        /// Own team's turns it still lasts (0 = gone).
        turns: u32,
    },
    /// An environmental event was telegraphed (§8.3): it starts in `turns` turns.
    EnvAnnounced {
        /// Event index (content `effects`, id order).
        event: u16,
        /// Turns until it starts.
        turns: u32,
    },
    /// An environmental event started.
    EnvStarted {
        /// Event index.
        event: u16,
    },
    /// An environmental event ended.
    EnvEnded {
        /// Event index.
        event: u16,
    },
    /// The ground is shaking (camera shake, rumble).
    Quake {
        /// Strength (1 = standard).
        strength: Fx,
    },
    /// A worm regained health.
    Healed {
        /// Who.
        worm: WormId,
        /// HP restored (after any cap).
        amount: u16,
    },
    /// A worm was teleported.
    Teleported {
        /// Who.
        worm: WormId,
        /// Where it was.
        from: Vec2Fx,
        /// Where it is now.
        to: Vec2Fx,
    },
    /// Sudden death started (§4.3).
    SuddenDeath,
    /// A `Collapse` sudden death crumbled the ground up to `line` (world y) to sand (#711);
    /// `points` samples the newly exposed crust (at most [`MAX_POUR_POINTS`]).
    Crumbled {
        /// The top of the crumbled band, world px.
        line: i32,
        /// Points along it where open ground turned, world px.
        points: Vec<IVec2>,
    },
    /// The match ended.
    MatchEnded {
        /// Winning team, or `None` for a draw.
        winner: Option<TeamId>,
    },
}
