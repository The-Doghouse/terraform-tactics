//! Material definitions (§5.1).

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use tt_fixed::Fx;
use tt_proto::MaterialId;

bitflags::bitflags! {
    /// Per-material flags copied into [`crate::Terrain`] for branch-free lookups.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
    pub struct MaterialFlags: u8 {
        /// Collides with bodies.
        const SOLID        = 1 << 0;
        /// Removed by carving.
        const DESTRUCTIBLE = 1 << 1;
        /// A liquid (water, lava): not solid, but not air.
        const LIQUID       = 1 << 2;
        /// Slippery surface.
        const ICE          = 1 << 3;
        /// Damages on contact.
        const HAZARD       = 1 << 4;
        /// Pours and slumps (#521): sand, snow.
        const GRANULAR     = 1 << 5;
        /// A granular material with a low angle of repose (about 27°: sand).
        const LOOSE        = 1 << 6;
    }
}

/// One material.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Material {
    /// Identifier, e.g. `"soil"`.
    pub name: String,
    /// Collides with bodies.
    pub solid: bool,
    /// Removed by explosions/carving.
    pub destructible: bool,
    /// Liquid (water/lava).
    pub liquid: bool,
    /// Relative density (debris mass).
    pub density: Fx,
    /// Surface friction, `[0, 1]`.
    pub friction: Fx,
    /// Bounciness, `[0, 1]`.
    pub restitution: Fx,
    /// Slippery (ice maps).
    pub is_ice: bool,
    /// Damage per contact tick (lava).
    pub damage_on_contact: Fx,
    /// Theme tint slot for rendering.
    pub tint_index: u8,
    /// Granular (#521): 0 holds any slope; 1 pours down slopes steeper than 45° (snow);
    /// 2 down slopes steeper than about 27° (sand).
    #[serde(default)]
    pub granular: u8,
}

impl Material {
    fn new(name: &str) -> Material {
        Material {
            name: name.to_string(),
            solid: true,
            destructible: true,
            liquid: false,
            density: Fx::ONE,
            friction: Fx::from_ratio(8, 10),
            restitution: Fx::from_ratio(3, 10),
            is_ice: false,
            damage_on_contact: Fx::ZERO,
            tint_index: 0,
            granular: 0,
        }
    }

    /// Lookup flags for this material.
    pub fn flags(&self) -> MaterialFlags {
        let mut f = MaterialFlags::empty();
        f.set(MaterialFlags::SOLID, self.solid && !self.liquid);
        f.set(MaterialFlags::DESTRUCTIBLE, self.destructible);
        f.set(MaterialFlags::LIQUID, self.liquid);
        f.set(MaterialFlags::ICE, self.is_ice);
        f.set(MaterialFlags::HAZARD, self.damage_on_contact > Fx::ZERO);
        let grain = self.solid && !self.liquid && self.granular > 0;
        f.set(MaterialFlags::GRANULAR, grain);
        f.set(MaterialFlags::LOOSE, grain && self.granular >= 2);
        f
    }
}

/// Up to 256 materials; index 0 is always air.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialTable {
    materials: Vec<Material>,
}

/// Ids of the [`MaterialTable::standard`] set.
pub mod materials {
    use tt_proto::MaterialId;
    /// Empty space.
    pub const AIR: MaterialId = MaterialId(0);
    /// Diggable earth: the bulk of most maps.
    pub const SOIL: MaterialId = MaterialId(1);
    /// Harder rock (destructible; mapgen uses it for cores and cave walls).
    pub const ROCK: MaterialId = MaterialId(2);
    /// Indestructible bedrock / border.
    pub const BEDROCK: MaterialId = MaterialId(3);
    /// Slippery ice.
    pub const ICE: MaterialId = MaterialId(4);
    /// Snow (accumulates from weather; slippery-ish).
    pub const SNOW: MaterialId = MaterialId(5);
    /// Lava: liquid hazard.
    pub const LAVA: MaterialId = MaterialId(6);
    /// Water pockets (the sea itself is `Terrain::water_level`).
    pub const WATER: MaterialId = MaterialId(7);
    /// Steel girder (placed; destructible).
    pub const GIRDER: MaterialId = MaterialId(8);
    /// Concrete (bridges, scenery).
    pub const CONCRETE: MaterialId = MaterialId(9);
    /// Sand (#521): pours and slumps to a low angle of repose.
    pub const SAND: MaterialId = MaterialId(10);
    /// Strata (#648): banded sedimentary rock: shale, sandstone, obsidian or blue ice,
    /// by theme. As hard as rock.
    pub const STRATA: MaterialId = MaterialId(11);
    /// Ore (#648): a pocket of glinting ore or crystal in the rock (gold, gems, amber, by
    /// theme). A crater in it yields crystal (§14.1).
    pub const ORE: MaterialId = MaterialId(12);
    /// Wood (#649): timber for structures: planks, beams, mine props. Light and soft.
    pub const WOOD: MaterialId = MaterialId(13);
    /// Brick (#649): coursed masonry for structures.
    pub const BRICK: MaterialId = MaterialId(14);
    /// Leaves (#718): a living tree's crown, cactus flesh. Light, soft, and it burns.
    pub const LEAVES: MaterialId = MaterialId(15);
}

impl MaterialTable {
    /// The built-in material set (ids in [`materials`]). Content (#16) may extend/override.
    pub fn standard() -> MaterialTable {
        let air = Material {
            solid: false,
            destructible: false,
            friction: Fx::ZERO,
            restitution: Fx::ZERO,
            density: Fx::ZERO,
            ..Material::new("air")
        };
        let soil = Material {
            tint_index: 1,
            ..Material::new("soil")
        };
        let rock = Material {
            density: Fx::TWO,
            friction: Fx::from_ratio(9, 10),
            tint_index: 2,
            ..Material::new("rock")
        };
        let bedrock = Material {
            destructible: false,
            density: Fx::from_int(3),
            tint_index: 3,
            ..Material::new("bedrock")
        };
        let ice = Material {
            is_ice: true,
            friction: Fx::from_ratio(5, 100),
            restitution: Fx::from_ratio(1, 10),
            tint_index: 4,
            ..Material::new("ice")
        };
        let snow = Material {
            friction: Fx::from_ratio(4, 10),
            density: Fx::HALF,
            tint_index: 5,
            granular: 1,
            ..Material::new("snow")
        };
        let lava = Material {
            liquid: true,
            destructible: false,
            damage_on_contact: Fx::from_int(5),
            tint_index: 6,
            ..Material::new("lava")
        };
        let water = Material {
            liquid: true,
            destructible: false,
            tint_index: 7,
            ..Material::new("water")
        };
        let girder = Material {
            density: Fx::from_int(4),
            friction: Fx::from_ratio(7, 10),
            tint_index: 8,
            ..Material::new("girder")
        };
        let concrete = Material {
            density: Fx::from_int(3),
            tint_index: 9,
            ..Material::new("concrete")
        };
        let sand = Material {
            friction: Fx::from_ratio(6, 10),
            restitution: Fx::from_ratio(1, 10),
            tint_index: 10,
            granular: 2,
            ..Material::new("sand")
        };
        let strata = Material {
            density: Fx::TWO,
            friction: Fx::from_ratio(8, 10),
            tint_index: 11,
            ..Material::new("strata")
        };
        let ore = Material {
            density: Fx::from_ratio(5, 2),
            friction: Fx::from_ratio(8, 10),
            tint_index: 12,
            ..Material::new("ore")
        };
        let wood = Material {
            density: Fx::from_ratio(6, 10),
            friction: Fx::from_ratio(7, 10),
            tint_index: 13,
            ..Material::new("wood")
        };
        let brick = Material {
            density: Fx::TWO,
            friction: Fx::from_ratio(8, 10),
            tint_index: 14,
            ..Material::new("brick")
        };
        let leaves = Material {
            density: Fx::from_ratio(2, 10),
            friction: Fx::from_ratio(6, 10),
            tint_index: 15,
            ..Material::new("leaves")
        };
        MaterialTable {
            materials: alloc::vec![
                air, soil, rock, bedrock, ice, snow, lava, water, girder, concrete, sand, strata,
                ore, wood, brick, leaves
            ],
        }
    }

    /// Material by id.
    pub fn get(&self, id: MaterialId) -> Option<&Material> {
        self.materials.get(id.0 as usize)
    }

    /// Number of materials.
    pub fn len(&self) -> usize {
        self.materials.len()
    }

    /// Never true for a valid table (air always exists).
    pub fn is_empty(&self) -> bool {
        self.materials.is_empty()
    }

    /// Flags for all 256 ids (undefined ids get no flags, i.e. behave as air).
    pub fn flag_table(&self) -> [MaterialFlags; 256] {
        let mut t = [MaterialFlags::empty(); 256];
        for (i, m) in self.materials.iter().enumerate() {
            t[i] = m.flags();
        }
        t
    }
}
