//! Generational arena (CLAUDE.md §3.2).
//!
//! Entities are stored in slots and **iterated in slot-index order**, never hash order. Freed
//! slots go on a LIFO free list and are reused with a bumped generation, so stale ids never
//! alias a new entity. The free list is part of the serialized state, because it decides
//! which id the next insert gets.

use alloc::vec::Vec;
use core::marker::PhantomData;
use serde::{Deserialize, Serialize};
use tt_proto::{
    CrateId, DropId, EntityId, FireId, MineId, ObjectId, ProjectileId, VehicleId, WormId,
};

/// A typed id that wraps an [`EntityId`].
pub trait ArenaId: Copy {
    /// Wrap a raw entity id.
    fn from_entity(id: EntityId) -> Self;
    /// The raw entity id.
    fn entity(self) -> EntityId;
}

macro_rules! arena_ids {
    ($($t:ty),*) => {$(
        impl ArenaId for $t {
            #[inline]
            fn from_entity(id: EntityId) -> Self { Self(id) }
            #[inline]
            fn entity(self) -> EntityId { self.0 }
        }
    )*};
}
arena_ids!(
    WormId,
    ProjectileId,
    CrateId,
    VehicleId,
    MineId,
    ObjectId,
    FireId,
    DropId
);

impl ArenaId for EntityId {
    #[inline]
    fn from_entity(id: EntityId) -> Self {
        id
    }
    #[inline]
    fn entity(self) -> EntityId {
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum Slot<T> {
    Occupied {
        generation: u32,
        value: T,
    },
    Free {
        generation: u32,
        next_free: Option<u32>,
    },
}

/// Generational arena of `T`, addressed by typed ids `I`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(bound(serialize = "T: Serialize", deserialize = "T: Deserialize<'de>"))]
pub struct Arena<I, T> {
    slots: Vec<Slot<T>>,
    free_head: Option<u32>,
    len: u32,
    #[serde(skip)]
    _id: PhantomData<fn() -> I>,
}

impl<I, T> Default for Arena<I, T> {
    fn default() -> Self {
        Arena {
            slots: Vec::new(),
            free_head: None,
            len: 0,
            _id: PhantomData,
        }
    }
}

impl<I: ArenaId, T> Arena<I, T> {
    /// An empty arena.
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty arena with room for `n` entities before reallocating.
    pub fn with_capacity(n: usize) -> Self {
        Arena {
            slots: Vec::with_capacity(n),
            ..Self::default()
        }
    }

    /// Number of live entities.
    #[inline]
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// `true` if no entities are live.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Insert, reusing the most recently freed slot if any. Returns the new id.
    pub fn insert(&mut self, value: T) -> I {
        self.len += 1;
        if let Some(index) = self.free_head {
            let slot = &mut self.slots[index as usize];
            let Slot::Free {
                generation,
                next_free,
            } = *slot
            else {
                unreachable!("free list points at an occupied slot");
            };
            self.free_head = next_free;
            let generation = generation.wrapping_add(1);
            *slot = Slot::Occupied { generation, value };
            I::from_entity(EntityId { index, generation })
        } else {
            let index = self.slots.len() as u32;
            self.slots.push(Slot::Occupied {
                generation: 0,
                value,
            });
            I::from_entity(EntityId {
                index,
                generation: 0,
            })
        }
    }

    /// Remove and return the entity, or `None` if the id is stale or unknown.
    pub fn remove(&mut self, id: I) -> Option<T> {
        let e = id.entity();
        let slot = self.slots.get_mut(e.index as usize)?;
        match slot {
            Slot::Occupied { generation, .. } if *generation == e.generation => {
                let freed = Slot::Free {
                    generation: e.generation,
                    next_free: self.free_head,
                };
                let Slot::Occupied { value, .. } = core::mem::replace(slot, freed) else {
                    unreachable!()
                };
                self.free_head = Some(e.index);
                self.len -= 1;
                Some(value)
            }
            _ => None,
        }
    }

    /// Shared access, or `None` if stale.
    #[inline]
    pub fn get(&self, id: I) -> Option<&T> {
        let e = id.entity();
        match self.slots.get(e.index as usize)? {
            Slot::Occupied { generation, value } if *generation == e.generation => Some(value),
            _ => None,
        }
    }

    /// Mutable access, or `None` if stale.
    #[inline]
    pub fn get_mut(&mut self, id: I) -> Option<&mut T> {
        let e = id.entity();
        match self.slots.get_mut(e.index as usize)? {
            Slot::Occupied { generation, value } if *generation == e.generation => Some(value),
            _ => None,
        }
    }

    /// `true` if `id` refers to a live entity.
    #[inline]
    pub fn contains(&self, id: I) -> bool {
        self.get(id).is_some()
    }

    /// Live entities in slot-index order.
    pub fn iter(&self) -> impl Iterator<Item = (I, &T)> + '_ {
        self.slots.iter().enumerate().filter_map(|(i, s)| match s {
            Slot::Occupied { generation, value } => Some((
                I::from_entity(EntityId {
                    index: i as u32,
                    generation: *generation,
                }),
                value,
            )),
            Slot::Free { .. } => None,
        })
    }

    /// Live entities in slot-index order, mutably.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (I, &mut T)> + '_ {
        self.slots
            .iter_mut()
            .enumerate()
            .filter_map(|(i, s)| match s {
                Slot::Occupied { generation, value } => Some((
                    I::from_entity(EntityId {
                        index: i as u32,
                        generation: *generation,
                    }),
                    value,
                )),
                Slot::Free { .. } => None,
            })
    }

    /// Ids of live entities in index order (collect first when you need to mutate other
    /// entities while walking).
    pub fn ids(&self) -> impl Iterator<Item = I> + '_ {
        self.iter().map(|(id, _)| id)
    }

    /// Remove every entity for which `keep` returns `false`, in index order.
    pub fn retain(&mut self, mut keep: impl FnMut(I, &mut T) -> bool) {
        for index in 0..self.slots.len() {
            let Slot::Occupied { generation, value } = &mut self.slots[index] else {
                continue;
            };
            let id = I::from_entity(EntityId {
                index: index as u32,
                generation: *generation,
            });
            if !keep(id, value) {
                self.remove(id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use proptest::prelude::*;

    type A = Arena<WormId, u32>;

    #[test]
    fn insert_get_remove_reuse() {
        let mut a = A::new();
        let x = a.insert(10);
        let y = a.insert(20);
        assert_eq!(a.get(x), Some(&10));
        assert_eq!(a.remove(x), Some(10));
        assert_eq!(a.get(x), None, "stale id");
        assert_eq!(a.remove(x), None);
        let z = a.insert(30);
        assert_eq!(z.0.index, x.0.index, "slot reused");
        assert_ne!(z.0.generation, x.0.generation);
        assert_eq!(a.get(x), None, "old id must not alias the new entity");
        assert_eq!(
            a.iter().map(|(_, v)| *v).collect::<alloc::vec::Vec<_>>(),
            vec![30, 20]
        );
        assert_eq!(a.len(), 2);
        let _ = y;
    }

    #[test]
    fn retain_in_index_order() {
        let mut a = A::new();
        for i in 0..10 {
            a.insert(i);
        }
        let mut seen = vec![];
        a.retain(|_, v| {
            seen.push(*v);
            *v % 2 == 0
        });
        assert_eq!(seen, (0..10).collect::<alloc::vec::Vec<_>>());
        assert_eq!(a.len(), 5);
    }

    proptest! {
        /// Model test: the arena behaves like a map from live ids to values, and the
        /// operation sequence alone determines every id (no hidden nondeterminism).
        #[test]
        fn model(ops in proptest::collection::vec((any::<bool>(), 0usize..16), 0..200)) {
            let run = || {
                let mut a = A::new();
                let mut live: alloc::vec::Vec<(WormId, u32)> = vec![];
                for (k, (ins, pick)) in ops.iter().enumerate() {
                    if *ins || live.is_empty() {
                        let id = a.insert(k as u32);
                        live.push((id, k as u32));
                    } else {
                        let (id, v) = live.remove(pick % live.len());
                        assert_eq!(a.remove(id), Some(v));
                    }
                    assert_eq!(a.len(), live.len());
                }
                for (id, v) in &live {
                    assert_eq!(a.get(*id), Some(v));
                }
                a
            };
            prop_assert_eq!(run(), run());
        }
    }
}
