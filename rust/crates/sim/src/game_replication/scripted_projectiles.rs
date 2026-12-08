//! Script effects share the identity and transform of the native projectile.

use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

/// Confirmed aliases are peer-local. Remember native actor identities until
/// leaving the room so delayed captured effects cannot expose a retired actor.
/// The actor allocator bounds this ledger to its existing finite ID pool.
#[derive(Clone, Default)]
pub(super) struct ProjectileReferences {
    known: Arc<HashSet<u32>>,
    active: BTreeMap<u32, u32>,
}

impl ProjectileReferences {
    pub(super) fn remember(&mut self, actor: u32) -> bool {
        if self.known.contains(&actor) {
            return false;
        }
        Arc::make_mut(&mut self.known).insert(actor)
    }

    pub(super) fn refresh(&mut self, active: BTreeMap<u32, u32>) -> bool {
        let changed = active != self.active;
        for actor in active.keys() {
            self.remember(*actor);
        }
        self.active = active;
        changed
    }

    pub(super) fn resolve(&self, actor: u32) -> Option<u32> {
        self.active
            .get(&actor)
            .copied()
            .or_else(|| self.known.contains(&actor).then_some(0))
    }
}

impl super::WorldDelivery {
    pub fn projectile_scene_ready(&self, entity: u32) -> bool {
        self.observed_projectiles.script_entity_ready(entity)
    }

    pub fn projectile_script_aliases(&self, actor: u32) -> Vec<u32> {
        self.observed_projectiles.script_entities(actor).collect()
    }

    pub fn resolve_projectile_reference(&self, actor: u32) -> Option<u32> {
        self.projectile_references.resolve(actor)
    }

    pub fn refresh_projectile_references(&mut self, active: BTreeMap<u32, u32>) -> bool {
        self.projectile_references.refresh(active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_projectile_references_wait_for_receipt_and_remember_retired_captures() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../../fixtures/behavior/projectile-reference-projection-v1.json"
        ))
        .unwrap();
        let input = &fixture["input"];
        let actor = input["actor"].as_u64().unwrap() as u32;
        let creator = input["creator"].as_u64().unwrap() as u32;
        let aliases = input["aliases"].as_array().unwrap();
        let mut instantaneous = ProjectileReferences::default();
        assert!(instantaneous.remember(actor));
        assert_eq!(
            instantaneous.resolve(actor),
            Some(0),
            "a launch and retirement in the same frame must not expose its captured internal reference"
        );
        assert!(!instantaneous.remember(actor));
        let mut peers = [
            ProjectileReferences::default(),
            ProjectileReferences::default(),
        ];
        for (peer, alias) in peers.iter_mut().zip(aliases) {
            assert!(peer.refresh(BTreeMap::from([(actor, 0)])));
            assert_eq!(peer.resolve(actor), Some(0));
            assert_eq!(peer.resolve(creator), None);
            let pending_capture = peer.clone();
            let alias = alias.as_u64().unwrap() as u32;
            assert!(peer.refresh(BTreeMap::from([(actor, alias)])));
            assert_eq!(peer.resolve(actor), Some(alias));
            assert_eq!(pending_capture.resolve(actor), Some(0));
            assert!(!peer.refresh(BTreeMap::from([(actor, alias)])));
            assert!(peer.refresh(BTreeMap::new()));
            assert_eq!(
                peer.resolve(actor),
                Some(0),
                "late captured actor must never become an internal reference"
            );
            assert_eq!(peer.resolve(creator), None);
        }
    }
}
