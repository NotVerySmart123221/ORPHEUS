//! Authored pass-through receivers transfer outgoing combat modifiers to a shot.
//! Query 010B is the native ray/projectile crossing channel; neither health nor
//! a hero identifier determines eligibility or the amplification amount.

use super::*;
use crate::room_script_world::{
    RoomScriptWorld, components::ScriptTagsAndModsComponent,
};
use crate::game_hitscan::{DamageTags, RayModifier, SurfaceCrossing};

const DAMAGE: u64 = 0x0d80_0000_0000_0317;
const HEAL: u64 = 0x0d80_0000_0000_0319;

struct Surface {
    entity: u32,
    receiver: Arc<receivers::ReceiverShape>,
    position: Vec3,
    yaw: i32,
    pitch: i32,
    modifiers: Vec<RayModifier>,
}

pub(crate) struct AmplificationSurfaces(Vec<Surface>);

impl AmplificationSurfaces {
    pub(crate) fn crossings(
        &self,
        origin: Vec3,
        direction: Vec3,
        reach: f64,
    ) -> Vec<SurfaceCrossing> {
        let mut hits: Vec<_> = self
            .0
            .iter()
            .filter_map(|surface| {
                let (distance, _) = surface.receiver.cast(
                    surface.position,
                    surface.yaw,
                    surface.pitch,
                    origin,
                    direction,
                    reach,
                )?;
                Some(SurfaceCrossing {
                    distance,
                    receiver: surface.entity,
                    modifiers: surface.modifiers.clone(),
                })
            })
            .collect();
        hits.sort_by(|a, b| {
            a.distance
                .total_cmp(&b.distance)
                .then_with(|| a.receiver.cmp(&b.receiver))
        });
        hits
    }
}

fn crossing_receiver(receiver: &receivers::ReceiverShape) -> bool {
    receiver.policy.overrides.iter().any(|entry| {
        entry
            .queries
            .iter()
            .any(|query| query.eq_ignore_ascii_case("00000000010B.097"))
            && entry.flags_8eb25f67 == Some(1)
            && entry.flags_c258455a == Some(1)
    })
}

fn identifier_array(node: &crate::script_graph::Node, field: &str) -> Option<DamageTags> {
    let mut tags = DamageTags::EMPTY;
    let Some(rows) = node.field(field).filter(|rows| !rows.is_null()) else {
        return Some(tags);
    };
    for row in rows.as_array()? {
        let tag = asset_guid(row).filter(|&tag| tag != 0)?;
        if !tags.push(tag) {
            return None;
        }
    }
    Some(tags)
}

fn extract_modifiers(
    ecs: &mut bevy_ecs::world::World,
    ecs_entity: Entity,
    graphs: &GraphStore,
    component: &Component,
) -> Vec<RayModifier> {
    let Some(snapshot) = component.snapshot() else {
        return Vec::new();
    };
    let entries: Vec<_> = ecs
        .get::<ScriptTagsAndModsComponent>(ecs_entity)
        .map(|t| {
            t.combat_mods
                .iter()
                .map(|(&site, &entry)| (site, entry))
                .collect()
        })
        .unwrap_or_default();
    let mut out = Vec::new();
    for (site, entry) in entries {
        if !matches!(entry.stat, DAMAGE | HEAL) {
            continue;
        }
        let Some(node) = graphs
            .graph(site.graph)
            .and_then(|graph| graph.node(site.node?))
        else {
            continue;
        };
        let Some(raw) = node.state else {
            continue;
        };
        if !snapshot
            .instances
            .get(&site.instance)
            .and_then(|instance| instance.states.get(&raw))
            .is_some_and(|state| state.active)
        {
            continue;
        }
        if ["m_5E6F1B8B", "m_6AA5D70F", "m_893AABFC", "m_E9517777"]
            .into_iter()
            .any(|field| node.field(field).is_some_and(|value| !value.is_null()))
        {
            continue;
        }
        let Some((required, excluded, added)) = identifier_array(node, "m_F60AA143")
            .zip(identifier_array(node, "m_5CFFCBAE"))
            .zip(identifier_array(node, "m_029060AC"))
            .map(|((required, excluded), added)| (required, excluded, added))
        else {
            continue;
        };
        let source_config = node.field("m_F7872851").cloned().unwrap_or(Json::Null);
        let source = if source_config.is_null() {
            None
        } else {
            let mut world = RoomScriptWorld {
                world: ecs,
                subject: ecs_entity,
            };
            component
                .evaluate_state_config(site.instance, raw, &source_config, &mut world)
                .ok()
                .and_then(|value| match value {
                    Value::Entity(entity) if valid_entity(entity) => Some(entity),
                    _ => None,
                })
        };
        out.push(RayModifier {
            stat: entry.stat,
            multiplicative: entry.multiplicative,
            value: entry.value,
            required,
            excluded,
            added,
            source,
        });
    }
    out
}

impl RoomSimulation {
    pub(in crate::game_combat) fn amplification_surfaces(
        &mut self,
        source: u32,
        team: Option<u8>,
        ffa: bool,
        tick: u32,
    ) -> AmplificationSurfaces {
        let Some((graphs, _)) = self.deployable_graphs() else {
            return AmplificationSurfaces(Vec::new());
        };
        let admitted = |owner, surface_team| {
            if ffa {
                owner == source
            } else {
                team == Some(surface_team)
            }
        };
        let pet_entries: Vec<(u32, Entity)> = self
            .actors_index()
            .pet_entities
            .iter()
            .map(|(&wire, &entity)| (wire, entity))
            .collect();
        let dep_entries: Vec<(u32, Entity)> = self
            .actors_index()
            .deployable_entities
            .iter()
            .map(|(&wire, &entity)| (wire, entity))
            .collect();

        let mut surfaces = Vec::new();
        for (wire, ecs_entity) in pet_entries {
            let candidate = self.world.get::<RoomPet>(ecs_entity).and_then(|pet| {
                if !admitted(pet.owner, pet.team)
                    || pet.vitals.as_ref().is_some_and(|hp| hp.death().is_some())
                {
                    return None;
                }
                let receiver = pet
                    .receiver
                    .as_ref()
                    .filter(|receiver| crossing_receiver(receiver))?;
                let position = if pet.attach.is_some() {
                    receivers::attached_origin(
                        pet.position,
                        pet.yaw,
                        pet.local_offset.unwrap_or([0.0; 3]),
                    )
                } else {
                    pet.position
                };
                Some((Arc::clone(receiver), position, pet.yaw))
            });
            let Some((receiver, position, yaw)) = candidate else {
                continue;
            };
            let component = self
                .world
                .get_mut::<RoomPet>(ecs_entity)
                .and_then(|mut pet| pet.component.take());
            let Some(component) = component else {
                continue;
            };
            let modifiers = extract_modifiers(&mut self.world, ecs_entity, &graphs, &component);
            if let Some(mut pet) = self.world.get_mut::<RoomPet>(ecs_entity) {
                pet.component = Some(component);
            }
            if !modifiers.is_empty() {
                surfaces.push(Surface {
                    entity: wire,
                    receiver,
                    position,
                    yaw,
                    pitch: 0,
                    modifiers,
                });
            }
        }

        for (wire, ecs_entity) in dep_entries {
            let candidate = self
                .world
                .get::<RoomDeployable>(ecs_entity)
                .and_then(|dep| {
                    if !admitted(dep.owner, dep.team) || dep.is_expired(tick) {
                        return None;
                    }
                    let receiver = dep
                        .receiver
                        .as_ref()
                        .filter(|receiver| crossing_receiver(receiver))?;
                    Some((Arc::clone(receiver), dep.position, dep.yaw))
                });
            let Some((receiver, position, yaw)) = candidate else {
                continue;
            };
            let component = self
                .world
                .get_mut::<RoomDeployable>(ecs_entity)
                .and_then(|mut dep| dep.component.take());
            let Some(component) = component else {
                continue;
            };
            let modifiers = extract_modifiers(&mut self.world, ecs_entity, &graphs, &component);
            if let Some(mut dep) = self.world.get_mut::<RoomDeployable>(ecs_entity) {
                dep.component = Some(component);
            }
            if !modifiers.is_empty() {
                surfaces.push(Surface {
                    entity: wire,
                    receiver,
                    position,
                    yaw,
                    pitch: 0,
                    modifiers,
                });
            }
        }
        AmplificationSurfaces(surfaces)
    }
}
