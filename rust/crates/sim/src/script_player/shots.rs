use std::sync::Arc;

use serde_json::Value as Json;

use super::{DeadeyeScene, lifecycle::PlayerBodyRuntime};
use crate::{
    commands::Command,
    game_combat::{
        BIOTIC_CANISTER, BIOTIC_FIELD_ENTITY, ObservedShot, PosedBioticField, PosedHitscan,
        PosedProjectile, PosedShot, Stun,
    },
    game_hitscan::{HitDefinition, aim_direction},
    game_projectiles::{ImpactSpawn, authored_number, local_prediction, predicted_sync},
    game_replication::OwnerBodyRuntime,
    mover::Mover,
    projectile_flight::{
        ProjectileBallistics, authored_gravity, posed_projectile_direction, posed_projectile_origin,
    },
    script_control::LEGACY_PROJECTILE_CONTROL,
    script_expr::to_float,
    script_init::ReportedShot,
    script_snapshot_wire::{ProjectedSnapshot, View},
    script_wire::Value,
    weapon_spread::for_each_authored_hitscan_direction,
};

impl PlayerBodyRuntime {
    /// Freeze the observer effect independently of the room's projectile flight.
    fn observer_projectile(
        &self,
        cached: &mut Option<Option<ProjectedSnapshot>>,
        report: ReportedShot,
        ballistics: &ProjectileBallistics,
        origin: [f64; 3],
        direction: [f64; 3],
        skip_owner: bool,
    ) -> Option<Arc<ObservedShot>> {
        let snapshot = cached
            .get_or_insert_with(|| {
                self.encoder()
                    .project(self.component.snapshot()?, View::Observer)
                    .ok()
            })
            .as_ref()?;
        let shot = report.event;
        let volley = snapshot.freeze_volley_with_states(
            shot,
            report.presentation,
            &report.presentation_states,
        )?;
        Some(Arc::new(
            ObservedShot::new(
                volley,
                ballistics.definition?,
                origin,
                direction,
                shot.frame,
                ballistics.lifetime,
            )
            .with_skip_owner(skip_owner),
        ))
    }

    pub(super) fn take_posed_shots(
        &mut self,
        command: Option<Command>,
        mover: &Mover,
    ) -> Vec<PosedShot> {
        let shots = self.component.take_reported_shots().unwrap_or_default();
        #[cfg(feature = "inspector")]
        if !shots.is_empty() && crate::owner_trace::enabled() {
            let pose_frame = command.map(|command| command.frame);
            for report in &shots {
                let shot = report.event;
                crate::owner_trace::record(format_args!(
                    "owner-volley vm-shot body={:08x} shot_frame={} pose_frame={pose_frame:?} instance={} state={} counter={} start_ms={} ordinal={}",
                    shot.entity,
                    shot.frame,
                    shot.instance,
                    shot.raw_state,
                    shot.activation,
                    shot.activation_ms,
                    shot.ordinal
                ));
            }
        }
        let Some(command) = command else {
            return Vec::new();
        };
        let [x, y, z] = mover.pose().position;
        let origin = [
            x,
            y + mover.eye_height() + f64::from(mover.spring_offset()),
            z,
        ];
        let mut posed = Vec::with_capacity(shots.len());
        let mut projected_observer = None;
        let mut pose = |report: ReportedShot| -> Option<()> {
            let shot = report.event;
            let node = self.component.shot_node(&shot)?;
            let flashbang =
                LEGACY_PROJECTILE_CONTROL.matches_shot(&self.env().graphs, shot.graph, node.pos);
            let stun_duration = flashbang
                .then(|| {
                    LEGACY_PROJECTILE_CONTROL
                        .duration(&self.env().graphs)
                        .cloned()
                })
                .flatten();
            // In retail 104319 data, every non-headshotting weapon explicitly sets
            // `m_A872C70E = 1`, while headshotting weapons omit it and default to 2.0x.
            let default_critical = 2.0;
            let graphs_ref = Arc::clone(&self.env().graphs);
            let deadeye_has_targets = self.owner_input().deadeye_scene.collision.is_some()
                || !self.owner_input().deadeye_scene.targets.is_empty();
            let deadeye_targets_non_empty = !self.owner_input().deadeye_scene.targets.is_empty();
            let locked_target = self.component.snapshot().and_then(|snapshot| {
                // Cassidy Deadeye (`536` + `5874`) or Soldier: 76 Tactical Visor (`2337`).
                if let Some(Value::Entity(entity)) = snapshot
                    .instances
                    .get(&shot.instance)
                    .and_then(|inst| inst.variables.get(&536))
                {
                    if let Some(Value::Array(visible)) = snapshot.variables.get(&5874) {
                        if visible.contains(&Value::Entity(*entity)) {
                            return Some(*entity);
                        }
                    }
                }
                match snapshot.variables.get(&2337) {
                    Some(&Value::Entity(entity))
                        if crate::script_expr::valid_entity(entity) && entity != shot.entity =>
                    {
                        return Some(entity);
                    }
                    Some(Value::Array(entities)) => {
                        if let Some(&Value::Entity(entity)) = entities.first() {
                            if crate::script_expr::valid_entity(entity) && entity != shot.entity {
                                return Some(entity);
                            }
                        }
                    }
                    _ => {}
                }
                None
            });
            let locked_aim_dir = locked_target.and_then(|entity| {
                if deadeye_has_targets {
                    DeadeyeScene::shot_direction(&self.owner_input().deadeye_scene, origin, entity)
                } else {
                    self.env()
                        .spatial_frame
                        .as_deref()?
                        .target_aim_direction(origin, entity)
                }
            });
            let mut evaluate = |config: &Json| {
                self.component.evaluate_shot_config(
                    &shot,
                    config,
                    &mut crate::room_script_world::RoomScriptWorld::new(
                        &mut self.ecs,
                        self.subject,
                    ),
                )
            };
            let impact_spawn = ImpactSpawn::from_volley(node, &mut evaluate).ok().flatten();
            let mine = impact_spawn.and_then(|spawn| spawn.scripted_handoff(&graphs_ref));
            if impact_spawn
                == Some(ImpactSpawn {
                    definition: BIOTIC_FIELD_ENTITY,
                    on_spawn_graph: None,
                })
                && node
                    .field("m_projectileEntity.m_entityDef")
                    .and_then(|config| evaluate(config).ok())
                    == Some(Value::Asset(BIOTIC_CANISTER))
                && self.leases.entity(BIOTIC_CANISTER, shot.frame, 0).is_some()
            {
                posed.push(PosedShot::BioticField(PosedBioticField {
                    shot,
                    feet: [x, y, z],
                }));
                return Some(());
            }
            let speed = node.field("m_projectileSpeed").unwrap_or(&Json::Null);
            if !speed.is_null() && to_float(&evaluate(speed).ok()?) != 0.0 {
                let origin = posed_projectile_origin(
                    node,
                    mover.pose().position,
                    mover.pose().yaw,
                    origin,
                    &mut evaluate,
                );
                let gravity = authored_gravity(&node.fields, &mut evaluate).ok()?;
                let count =
                    authored_number(node.field("m_numProjectilesPerShot"), 1.0, &mut evaluate)
                        .ok()?;
                if !count.is_finite() || count < 1.0 || count > 32.0 {
                    return None;
                }
                let mut ballistics = ProjectileBallistics::from_authored_with_critical(
                    node,
                    default_critical,
                    &mut evaluate,
                )
                .ok()??;
                if mine.is_some() {
                    // The handoff model never rebounds: first contact with the
                    // solid world is its deploy, like the accepted reference.
                    ballistics.terrain_rebound = None;
                }
                let direct_policy = node
                    .field("m_6396149F")
                    .map(crate::game_hitscan::HitTargetPolicy::from_authored);
                let blast_policy = node
                    .field("m_D2D11CE9")
                    .map(crate::game_hitscan::HitTargetPolicy::from_authored);
                let target_policy = match (
                    direct_policy.filter(|_| ballistics.direct.is_some_and(|h| h.amount > 0.0)),
                    blast_policy.filter(|_| {
                        ballistics
                            .blast
                            .as_ref()
                            .is_some_and(|b| b.hit.amount > 0.0 || b.knockback.is_some())
                    }),
                ) {
                    (Some(d), Some(b)) => d.union(b),
                    (Some(d), None) => d,
                    (None, Some(b)) => b,
                    (None, None) => crate::game_hitscan::HitTargetPolicy::default(),
                };
                let piercing = node
                    .field("m_6396149F.m_0A5ED456")
                    .filter(|v| !v.is_null())
                    .and_then(|v| evaluate(v).ok())
                    .is_some_and(|v| crate::script_expr::truthy(&v))
                    && ballistics
                        .blast
                        .as_ref()
                        .is_none_or(|b| b.hit.amount <= 0.0 && b.knockback.is_none());
                let post_bounce_fuse = node
                    .field("m_B752FBAE")
                    .filter(|v| !v.is_null())
                    .and_then(|v| evaluate(v).ok())
                    .map(|v| to_float(&v))
                    .filter(|v| v.is_finite() && *v > 0.0);
                let sticky_delay = node
                    .field("m_55E8761C.m_12654E6E")
                    .filter(|v| !v.is_null())
                    .and_then(|v| evaluate(v).ok())
                    .is_some_and(|v| crate::script_expr::truthy(&v))
                    .then_some(1.0);
                let persist_entity = node
                    .field("m_55E8761C.m_147777B3")
                    .filter(|v| !v.is_null())
                    .and_then(|v| evaluate(v).ok())
                    .is_some_and(|v| crate::script_expr::truthy(&v));
                let direct_effect = node
                    .field("m_6396149F.m_modifyHealth.m_277A4ECA")
                    .filter(|v| !v.is_null())
                    .and_then(|v| evaluate(v).ok())
                    .and_then(|v| match v {
                        Value::Asset(guid) if guid != 0 => Some(guid),
                        _ => None,
                    });
                let blast_effect = node
                    .field("m_D2D11CE9.m_modifyHealth.m_277A4ECA")
                    .filter(|v| !v.is_null())
                    .and_then(|v| evaluate(v).ok())
                    .and_then(|v| match v {
                        Value::Asset(guid) if guid != 0 => Some(guid),
                        _ => None,
                    });
                // If the volley specifies a persistent projectile entity (`m_147777B3 = true`)
                // without an explicit `m_49CBA3BC` impact spawn (e.g. Concussion Mine,
                // Dynamite, Translocator, Sentry Turret, Pulse Bomb), promote its authored
                // entity definition and primary graph from the retail entity catalog.
                let impact_spawn = impact_spawn.or_else(|| {
                    if !persist_entity {
                        return None;
                    }
                    let definition = ballistics.definition?;
                    let on_spawn_graph = graphs_ref.entity_body(definition).and_then(|b| {
                        b.graphs
                            .iter()
                            .filter_map(|binding| binding.graph)
                            .find(|&g| !graphs_ref.is_shared_hero_base_graph(g))
                            .map(|idx| 0x0580_0000_0000_0000 | u64::from(idx))
                    });
                    Some(ImpactSpawn {
                        definition,
                        on_spawn_graph,
                    })
                });
                if ballistics.direct.is_some_and(|hit| hit.amount < 0.0)
                    || ballistics
                        .blast
                        .as_ref()
                        .is_some_and(|blast| blast.hit.amount < 0.0)
                {
                    return None;
                }
                if impact_spawn.is_none()
                    && ballistics.definition.is_none()
                    && !ballistics.direct.is_some_and(|hit| hit.amount > 0.0)
                    && !ballistics
                        .blast
                        .as_ref()
                        .is_some_and(|blast| blast.hit.amount > 0.0 || blast.knockback.is_some())
                {
                    return None;
                }
                let predicted = node.is_networked()
                    && local_prediction(node)
                    && predicted_sync(node, &mut evaluate).ok()?
                    && count == 1.0
                    && ballistics
                        .definition
                        .is_some_and(|def| self.leases.entity(def, shot.frame, 0).is_some());
                let stun = if flashbang {
                    let effect = node.field("m_D2D11CE9.m_modifyHealth.m_277A4ECA")?;
                    if !LEGACY_PROJECTILE_CONTROL.has_effect_marker(&evaluate(effect).ok()?) {
                        return None;
                    }
                    Some(Stun::from_seconds(to_float(
                        &evaluate(stun_duration.as_ref()?).ok()?,
                    ))?)
                } else {
                    None
                };
                // Suppress only a projectile admitted to the owner's native
                // lease. A local-prediction flag alone can still select a
                // server-only burst, which needs native entities for its owner.
                let skip_owner = predicted;
                // Prediction owns the shooter's leased entity. Every other
                // viewer still needs a frozen volley and a native launch.
                let can_present_volley = node.is_networked()
                    && ballistics.definition.is_some()
                    && ballistics.speed.is_finite()
                    && ballistics.speed > 0.0
                    && ballistics.lifetime.is_finite()
                    && ballistics.lifetime > 0.0;
                if count == 1.0 {
                    let base_aim = locked_aim_dir.unwrap_or_else(|| aim_direction(&command));
                    let direction = posed_projectile_direction(node, base_aim, &mut evaluate)?;
                    let expiry_volley = node.field("m_747ECB51").and_then(|transition| {
                        crate::script_enemy::projectile_expiry_pattern(
                            transition,
                            direction,
                            &shot,
                            node.pos,
                            2.0,
                            &mut evaluate,
                        )
                    });
                    let presentation = if can_present_volley {
                        self.observer_projectile(
                            &mut projected_observer,
                            report,
                            &ballistics,
                            origin,
                            direction,
                            skip_owner,
                        )
                    } else {
                        None
                    };
                    let hit_effect = stun.map(|_| crate::script_init::Site {
                        entity: shot.entity,
                        instance: shot.instance,
                        graph: shot.graph,
                        node: Some(node.pos),
                    });
                    posed.push(PosedShot::Projectile(Box::new(PosedProjectile {
                        expiry_volley,
                        stun,
                        hit_effect,
                        shot,
                        ballistics,
                        origin,
                        direction,
                        gravity,
                        predicted,
                        target_policy,
                        piercing,
                        impact_spawn,
                        mine,
                        post_bounce_fuse,
                        sticky_delay,
                        direct_effect,
                        blast_effect,
                        presentation,
                    })));
                } else {
                    if !node.field("m_5EC1EB38").is_some_and(Json::is_object) {
                        return None;
                    }
                    let base_dir =
                        posed_projectile_direction(node, aim_direction(&command), &mut evaluate)
                            .unwrap_or_else(|| aim_direction(&command));
                    let mut directions = Vec::new();
                    for_each_authored_hitscan_direction(
                        node,
                        &report,
                        base_dir,
                        &mut evaluate,
                        |direction| directions.push(direction),
                    );
                    let directions: Vec<_> = directions
                        .into_iter()
                        .map(|direction| {
                            let expiry_volley = node.field("m_747ECB51").and_then(|transition| {
                                crate::script_enemy::projectile_expiry_pattern(
                                    transition,
                                    direction,
                                    &shot,
                                    node.pos,
                                    2.0,
                                    &mut evaluate,
                                )
                            });
                            (direction, expiry_volley)
                        })
                        .collect();
                    let presentation = if can_present_volley {
                        self.observer_projectile(
                            &mut projected_observer,
                            report,
                            &ballistics,
                            origin,
                            aim_direction(&command),
                            skip_owner,
                        )
                    } else {
                        None
                    };
                    let hit_effect = stun.map(|_| crate::script_init::Site {
                        entity: shot.entity,
                        instance: shot.instance,
                        graph: shot.graph,
                        node: Some(node.pos),
                    });
                    for (direction, expiry_volley) in directions {
                        posed.push(PosedShot::Projectile(Box::new(PosedProjectile {
                            expiry_volley,
                            stun,
                            hit_effect,
                            shot,
                            ballistics: ballistics.clone(),
                            origin,
                            direction,
                            gravity,
                            predicted: false,
                            target_policy,
                            piercing,
                            impact_spawn,
                            mine,
                            post_bounce_fuse,
                            sticky_delay,
                            direct_effect,
                            blast_effect,
                            presentation: presentation.clone(),
                        })));
                    }
                }
                return Some(());
            }
            let hit_config = node.field("m_6396149F")?;
            let hit = HitDefinition::from_authored_with_critical(
                hit_config,
                default_critical,
                &mut evaluate,
            )
            .ok()??;
            if hit.amount <= 0.0 {
                return None;
            }
            let hit_policy = crate::game_hitscan::HitTargetPolicy::from_authored(hit_config);
            let reach = node.field("m_FEC435C6").unwrap_or(&Json::Null);
            let reach = if reach.is_null() {
                0.0
            } else {
                to_float(&evaluate(reach).ok()?)
            };
            let mut push_hitscan = |direction| {
                let shot_box = Box::new(PosedHitscan {
                    source: shot.entity,
                    origin,
                    direction,
                    command,
                    shot_frame: shot.frame,
                    reach,
                    hit,
                });
                if hit_policy.affects_allies
                    || hit_policy.healing
                    || hit_policy.status_effect.is_some()
                {
                    posed.push(PosedShot::AllyHitscan(shot_box, hit_policy));
                } else {
                    posed.push(PosedShot::Hitscan(shot_box));
                }
            };
            if let Some(direction) = locked_aim_dir {
                push_hitscan(direction);
            } else if locked_target.is_some() && deadeye_targets_non_empty {
                return None;
            } else {
                for_each_authored_hitscan_direction(
                    node,
                    &report,
                    aim_direction(&command),
                    &mut evaluate,
                    push_hitscan,
                );
            }
            Some(())
        };
        for report in shots {
            pose(report);
        }
        posed
    }
}
