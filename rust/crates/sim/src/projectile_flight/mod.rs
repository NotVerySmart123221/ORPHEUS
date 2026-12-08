//! Server-side projectile flight and splash for build 104319.
//!
//! Uses the swept target capsules and map ray from the match. Damage and
//! network delivery are separate so a predicted alias never hits twice.
//! The reference is ow174/game/combat.py.

use serde_json::Value as Json;

pub use crate::script_init::Knockback;

#[cfg(test)]
#[path = "knockback.rs"]
mod knockback_tests;

mod deflection;

use crate::{
    collision_index::IndexError,
    game_clock::TICK_PERIOD,
    game_hitscan::{
        HitDefinition, HitTargetPolicy, HurtPose, Impact, ImpactGeometry, RayAmplification,
        SurfaceCrossing, TargetPose,
    },
    game_projectiles::authored_number,
    script_expr::EvalError,
    script_graph::Node,
    script_wire::Value,
    static_ray::{MIN_SURFACE_DISTANCE, SurfaceHit, Vec3, along, norm},
};

const DEFAULT_LIFETIME: f64 = 5.0;
const EPSILON: f64 = 1e-9;
const DISTANCE_ONLY_RAY_OFFSET: f64 = 1e-4;
const SURFACE_RAY_OFFSET: f64 = 2.0 * MIN_SURFACE_DISTANCE;
const REBOUND_SEPARATION: f64 = 0.001;

#[derive(Clone, Copy)]
struct WallContact {
    distance: f64,
    normal: Option<Vec3>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectileBallistics {
    pub speed: f64,
    pub lifetime: f64,
    pub max_distance: Option<f64>,
    pub radius: f64,
    pub(crate) terrain_radius: f32,
    pub definition: Option<u64>,
    pub direct: Option<HitDefinition>,
    pub blast: Option<Blast>,
    pub(crate) terrain_rebound: Option<TerrainRebound>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Blast {
    pub hit: HitDefinition,
    pub rings: Vec<(f64, f64)>,
    pub self_damage_scale: f64,
    pub self_knockback_scale: f32,
    pub knockback: Option<Knockback>,
    pub detonate_on_expiry: bool,
}

impl ProjectileBallistics {
    pub fn from_authored(
        node: &Node,
        evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
    ) -> Result<Option<Self>, EvalError> {
        Self::from_fields_with_critical(&node.fields, 1.0, evaluate)
    }

    pub(crate) fn from_authored_with_critical(
        node: &Node,
        default_critical: f64,
        evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
    ) -> Result<Option<Self>, EvalError> {
        Self::from_fields_with_critical(&node.fields, default_critical, evaluate)
    }

    #[cfg(test)]
    pub(crate) fn from_fields(
        fields: &Json,
        evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
    ) -> Result<Option<Self>, EvalError> {
        Self::from_fields_with_critical(fields, 1.0, evaluate)
    }

    pub(crate) fn from_fields_with_critical(
        fields: &Json,
        default_critical: f64,
        mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
    ) -> Result<Option<Self>, EvalError> {
        let field = |path| crate::script_graph::field_at(fields, path);
        let speed = authored_number(field("m_projectileSpeed"), 0.0, &mut evaluate)?;
        if !speed.is_finite() || speed <= 0.0 {
            return Ok(None);
        }
        let mut lifetime = authored_number(
            field("m_projectileLifetime"),
            DEFAULT_LIFETIME,
            &mut evaluate,
        )?;
        if lifetime == 0.0 {
            lifetime = DEFAULT_LIFETIME;
        }
        let reach = authored_number(field("m_FEC435C6"), 0.0, &mut evaluate)?;
        if !lifetime.is_finite() || lifetime <= 0.0 || !reach.is_finite() || reach < 0.0 {
            return Ok(None);
        }
        let definition = match field("m_projectileEntity.m_entityDef") {
            Some(config) => match evaluate(config)? {
                Value::Asset(0)
                    if config["$"] == "STU_8556841E"
                        && config.get("m_entityDef") == Some(&Json::Null)
                        && config.get("m_resourceKey") == Some(&Json::Null)
                        && crate::script_expr::native_fields(
                            config,
                            &["m_entityDef", "m_resourceKey"],
                        ) =>
                {
                    None
                }
                Value::Asset(0) => {
                    return Err(EvalError::MalformedConfig("projectile entity definition"));
                }
                Value::Asset(definition) => Some(definition),
                _ => None,
            },
            None => None,
        };
        let radius = authored_number(field("m_6396149F.m_57DAE1B5"), 0.0, &mut evaluate)?;
        let ally_radius = authored_number(field("m_6396149F.m_71A4B759"), 0.0, &mut evaluate)?;
        let radius = if radius.is_finite() && radius > 0.0 {
            radius
        } else if ally_radius.is_finite() && ally_radius > 0.0 {
            ally_radius
        } else {
            0.0
        };
        let terrain_radius = field("m_8236947A")
            .filter(|config| config["$"] == "STU_20C861FB")
            .and_then(|config| config.get("m_9655ED90"));
        let terrain_radius = authored_number(terrain_radius, 0.0, &mut evaluate)? as f32;
        if !terrain_radius.is_finite() || terrain_radius < 0.0 {
            return Err(EvalError::MalformedConfig("projectile terrain radius"));
        }
        let direct = HitDefinition::from_authored_with_critical(
            field("m_6396149F").unwrap_or(&Json::Null),
            default_critical,
            &mut evaluate,
        )?;
        let config = field("m_D2D11CE9").unwrap_or(&Json::Null);
        let blast = if let Some(hit) = HitDefinition::from_authored(config, &mut evaluate)? {
            let mut rings = Vec::new();
            if let Some(rows) = config.get("m_0D30E40C").and_then(Json::as_array) {
                for row in rows.iter().filter(|row| row.is_object()) {
                    let radius = authored_number(row.get("m_radius"), 0.0, &mut evaluate)?;
                    let scalar = authored_number(row.get("m_B399CACB"), 0.0, &mut evaluate)?;
                    if radius.is_finite() && scalar.is_finite() {
                        rings.push((radius, scalar));
                    }
                }
            }
            rings.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
            let scale = authored_number(config.get("m_8A3E3883"), 0.0, &mut evaluate)?;
            let self_knockback = &config["m_49F60FB8"];
            let self_knockback_enabled = self_knockback.as_bool() == Some(true)
                || self_knockback.as_u64() == Some(1)
                || (!self_knockback.is_null()
                    && self_knockback.is_object()
                    && evaluate(self_knockback)
                        .ok()
                        .is_some_and(|v| crate::script_expr::truthy(&v)));
            let self_knockback_scale = if self_knockback_enabled {
                authored_number(config.get("m_2FE97560"), 1.0, &mut evaluate).unwrap_or(1.0) as f32
            } else {
                0.0
            };
            Some(Blast {
                hit,
                rings,
                self_damage_scale: if scale.is_finite() {
                    scale.max(0.0)
                } else {
                    0.0
                },
                self_knockback_scale: if self_knockback_scale.is_finite() {
                    self_knockback_scale.max(0.0)
                } else {
                    0.0
                },
                knockback: Knockback::from_authored(&config["m_modifyHealth"], &mut evaluate),
                detonate_on_expiry: config
                    .get("m_EEB99E41")
                    .filter(|value| !value.is_null())
                    .and_then(|value| evaluate(value).ok())
                    .is_some_and(|value| crate::script_expr::truthy(&value)),
            })
        } else {
            None
        };
        Ok(Some(Self {
            speed,
            lifetime,
            max_distance: (reach > 0.0).then_some(reach),
            radius,
            terrain_radius,
            definition,
            direct,
            blast,
            terrain_rebound: TerrainRebound::from_authored(field("m_E365DB20"), &mut evaluate)?,
        }))
    }
}

/// Static terrain response declared by the shared volley configuration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TerrainRebound {
    limit: u32,
    normal_retention: f64,
    tangent_retention: f64,
    sideways_retention: f64,
    uphill_retention: f64,
    tangent_loss: f64,
    sideways_loss: f64,
    uphill_loss: f64,
    downhill_loss: f64,
}

impl TerrainRebound {
    fn from_authored(
        config: Option<&Json>,
        evaluate: &mut impl FnMut(&Json) -> Result<Value, EvalError>,
    ) -> Result<Option<Self>, EvalError> {
        let Some(config) = config.filter(|config| config["$"] == "STU_3FE1A93B") else {
            return Ok(None);
        };
        let Some(enabled) = config.get("m_D9EFD182").filter(|config| !config.is_null()) else {
            return Ok(None);
        };
        if !crate::script_expr::truthy(&evaluate(enabled)?) {
            return Ok(None);
        }
        let Some(limit) = config.get("m_360294F0").filter(|config| !config.is_null()) else {
            return Ok(None);
        };
        let Value::Integer(limit) = evaluate(limit)? else {
            return Err(EvalError::MalformedConfig("projectile rebound count"));
        };
        let limit = u32::try_from(limit)
            .map_err(|_| EvalError::MalformedConfig("projectile rebound count"))?;
        let normal_retention = authored_number(config.get("m_0D20DAFD"), 1.0, evaluate)?;
        let tangent_retention = authored_number(config.get("m_C29D35E8"), 1.0, evaluate)?;
        let sideways_retention = authored_number(config.get("m_2F054D7D"), 1.0, evaluate)?;
        let uphill_retention = authored_number(config.get("m_A28234C2"), 1.0, evaluate)?;
        let tangent_loss = authored_number(config.get("m_CE33458D"), 0.0, evaluate)? * 0.016;
        let sideways_loss = authored_number(config.get("m_F28BB504"), 0.0, evaluate)? * 0.016;
        let uphill_loss = authored_number(config.get("m_7D58A06F"), 0.0, evaluate)? * 0.016;
        let downhill_loss = authored_number(config.get("m_446C07E6"), 0.0, evaluate)? * 0.016;
        if [
            normal_retention,
            tangent_retention,
            sideways_retention,
            uphill_retention,
        ]
        .into_iter()
        .any(|retention| !(0.0..=1.0).contains(&retention))
            || [tangent_loss, sideways_loss, uphill_loss, downhill_loss]
                .into_iter()
                .any(|loss| !loss.is_finite() || loss < 0.0)
        {
            return Err(EvalError::MalformedConfig(
                "projectile rebound coefficients",
            ));
        }
        Ok(Some(Self {
            limit,
            normal_retention,
            tangent_retention,
            sideways_retention,
            uphill_retention,
            tangent_loss,
            sideways_loss,
            uphill_loss,
            downhill_loss,
        }))
    }

    fn reflect(self, incident: Vec3, normal: Vec3) -> Vec3 {
        let approach = incident[0] * normal[0] + incident[1] * normal[1] + incident[2] * normal[2];
        if approach >= 0.0 {
            return incident;
        }
        let mut tangent = along(incident, normal, -approach);
        let original_upward = tangent[1];
        let projected_up = along([0.0, 1.0, 0.0], normal, -normal[1]);
        let up_length = norm(projected_up);
        let up = if up_length > EPSILON {
            projected_up.map(|axis| axis / up_length)
        } else {
            [0.0, 1.0, 0.0]
        };
        let shrink = |vector: Vec3, loss: f64| {
            let speed = norm(vector);
            let scale = if speed > 0.0 {
                (1.0 - loss / speed).max(0.0)
            } else {
                0.0
            };
            vector.map(|axis| axis * scale)
        };
        let dot =
            |left: Vec3, right: Vec3| left.into_iter().zip(right).map(|(a, b)| a * b).sum::<f64>();
        let has_sideways = |vector: Vec3| norm(vector) - vector[1].abs() > 0.004;
        tangent = shrink(tangent, self.tangent_loss);
        if self.sideways_loss > 0.0 && has_sideways(tangent) {
            let vertical = dot(tangent, up);
            let sideways = shrink(along(tangent, up, -vertical), self.sideways_loss);
            tangent = along(sideways, up, vertical);
        }
        let vertical = dot(tangent, up);
        let loss = if original_upward > 0.0 {
            self.uphill_loss
        } else if original_upward < 0.0 {
            self.downhill_loss
        } else {
            0.0
        };
        let after_loss = vertical.signum() * (vertical.abs() - loss).max(0.0);
        tangent = along(tangent, up, after_loss - vertical);
        tangent = tangent.map(|axis| axis * self.tangent_retention);
        if has_sideways(tangent) {
            let vertical = dot(tangent, up);
            tangent = along(
                along(tangent, up, -vertical).map(|axis| axis * self.sideways_retention),
                up,
                vertical,
            );
        }
        if original_upward > 0.0 {
            let vertical = dot(tangent, up);
            tangent = along(tangent, up, vertical * (self.uphill_retention - 1.0));
        }
        along(tangent, normal, -approach * self.normal_retention)
    }
}

impl Blast {
    fn affects_shooter(&self) -> bool {
        (self.knockback.is_some() && self.self_knockback_scale > 0.0)
            || (self.hit.amount > 0.0 && self.self_damage_scale > 0.0)
    }

    fn multiplier(&self, distance: f64) -> f64 {
        let Some(&(mut previous, mut scalar)) = self.rings.first() else {
            return 0.0;
        };
        if distance <= previous {
            return scalar;
        }
        for &(radius, next) in &self.rings[1..] {
            if distance <= radius {
                let share = (distance - previous) / (radius - previous).max(EPSILON);
                return scalar + (next - scalar) * share;
            }
            previous = radius;
            scalar = next;
        }
        0.0
    }
}

#[derive(Clone, Copy, Debug)]
struct StuckState {
    anchor: Option<(u32, Vec3)>,
    splash_origin: Vec3,
    remaining: f64,
}

pub struct ProjectileFlight {
    ballistics: ProjectileBallistics,
    position: Vec3,
    direction: Vec3,
    remaining: f64,
    travelled: f64,
    distance_travelled: f64,
    last_tick: Option<u32>,
    ended: bool,
    expiry_blast: bool,
    gravity: f32,
    velocity: Vec3,
    terrain_rebounds: u32,
    post_bounce_fuse: Option<f64>,
    sticky_delay: Option<f64>,
    stuck: Option<StuckState>,
    direct_effect: Option<u64>,
    blast_effect: Option<u64>,
    piercing: bool,
    hit_actors: Vec<u32>,
    piercing_impacts: Vec<Impact>,
    target_policy: HitTargetPolicy,
    pub(crate) source_volley: Option<crate::script_init::ShotEvent>,
    #[allow(dead_code)]
    pub(crate) script_entity: Option<u32>,
    amplification: RayAmplification,
    deflected_owner: Option<(u32, u8)>,
    contact_interceptors: Vec<u32>,
}

#[derive(Debug, PartialEq)]
pub struct FlightEnd {
    pub point: Vec3,
    /// The directly contacted actor, if the flight ended against one.
    pub contact: Option<u32>,
    /// The static surface normal at a world contact. Actors, sticks and
    /// expiry ends carry no authored surface, so they report `None`.
    pub normal: Option<Vec3>,
    pub travelled: f64,
    pub impacts: Vec<Impact>,
    pub expired: bool,
    pub impact: bool,
}

enum Segment {
    Complete,
    Rebounded(f64),
    Ended(FlightEnd),
}

impl ProjectileFlight {
    pub(crate) fn definition(&self) -> Option<u64> {
        self.ballistics.definition
    }

    pub(crate) fn affects_shooter(&self) -> bool {
        self.ballistics
            .blast
            .as_ref()
            .is_some_and(Blast::affects_shooter)
    }

    pub(crate) fn target_policy(&self) -> HitTargetPolicy {
        self.target_policy
    }

    pub(crate) fn with_target_policy(mut self, policy: HitTargetPolicy) -> Self {
        self.target_policy = policy;
        self
    }

    pub(crate) fn with_piercing(mut self, piercing: bool) -> Self {
        self.piercing = piercing;
        self
    }

    pub(crate) fn with_post_bounce_fuse(mut self, fuse: Option<f64>) -> Self {
        self.post_bounce_fuse = fuse.filter(|f| f.is_finite() && *f > 0.0);
        if self.post_bounce_fuse.is_some() && self.ballistics.blast.is_some() {
            self.expiry_blast = true;
        }
        self
    }

    pub(crate) fn with_sticky_delay(mut self, delay: Option<f64>) -> Self {
        self.sticky_delay = delay.filter(|d| d.is_finite() && *d > 0.0);
        self
    }

    pub(crate) fn with_effects(
        mut self,
        direct_effect: Option<u64>,
        blast_effect: Option<u64>,
    ) -> Self {
        self.direct_effect = direct_effect;
        self.blast_effect = blast_effect;
        self
    }

    pub(crate) fn position(&self) -> Vec3 {
        self.position
    }

    pub(crate) fn inherit_continuation(&mut self, parent: &Self) {
        self.source_volley = parent.source_volley;
        self.target_policy = parent.target_policy;
        self.amplification = parent.amplification.clone();
        self.deflected_owner = parent.deflected_owner;
    }

    #[allow(dead_code)]
    pub(crate) fn amplification(&self) -> &RayAmplification {
        &self.amplification
    }

    #[allow(dead_code)]
    pub(crate) fn travelled_seconds(&self) -> f64 {
        self.travelled
    }

    pub(crate) fn velocity(&self) -> Vec3 {
        self.velocity
    }

    pub(crate) fn has_rebounded(&self) -> bool {
        self.terrain_rebounds > 0
    }

    pub(crate) fn is_piercing(&self) -> bool {
        self.piercing
    }

    pub(crate) fn barrier_impact_damage(&self) -> f64 {
        let amplified = |hit: HitDefinition, distance| {
            let mut impact = Impact {
                boost_sources: Default::default(),
                tags: hit.tags,
                entity: 0,
                distance,
                damage: hit.damage_at(distance, false),
                critical: false,
                loadout: hit.loadout,
                impulse: None,
                geometry: None,
            };
            self.amplification.apply(&mut impact, false);
            impact.damage
        };
        let direct = self
            .ballistics
            .direct
            .map_or(0.0, |hit| amplified(hit, self.distance_travelled));
        let blast = self
            .ballistics
            .blast
            .as_ref()
            .map_or(0.0, |blast| amplified(blast.hit, 0.0));
        direct.max(blast)
    }

    #[allow(dead_code)]
    pub(crate) fn terrain_radius(&self) -> f32 {
        self.ballistics.terrain_radius
    }

    #[allow(dead_code)]
    pub(crate) fn direct_profile_amount(&self) -> Option<f64> {
        self.ballistics.direct.map(|hit| hit.amount)
    }

    pub(crate) fn direct_effect(&self) -> Option<u64> {
        self.direct_effect
    }

    pub(crate) fn blast_effect(&self) -> Option<u64> {
        self.blast_effect
    }

    pub(crate) fn drain_piercing_impacts(&mut self) -> Vec<Impact> {
        std::mem::take(&mut self.piercing_impacts)
    }

    pub(crate) fn blast_radius(&self) -> f64 {
        self.ballistics
            .blast
            .as_ref()
            .and_then(|blast| blast.rings.last().map(|&(radius, _)| radius))
            .filter(|radius| radius.is_finite() && *radius > 0.0)
            .unwrap_or(0.0)
    }

    pub fn new(
        ballistics: ProjectileBallistics,
        position: Vec3,
        direction: Vec3,
        fired_at: Option<u32>,
    ) -> Option<Self> {
        if !ballistics.speed.is_finite()
            || ballistics.speed <= 0.0
            || !ballistics.lifetime.is_finite()
            || ballistics.lifetime <= 0.0
            || !(ballistics.speed * ballistics.lifetime).is_finite()
            || ballistics
                .max_distance
                .is_some_and(|range| !range.is_finite() || range <= 0.0)
            || !position.into_iter().chain(direction).all(f64::is_finite)
            || (direction.iter().map(|value| value * value).sum::<f64>() - 1.0).abs() > 1e-6
        {
            return None;
        }
        let expiry_blast = ballistics
            .blast
            .as_ref()
            .is_some_and(|blast| blast.detonate_on_expiry);
        Some(Self {
            remaining: ballistics.lifetime,
            velocity: direction.map(|axis| axis * ballistics.speed),
            ballistics,
            position,
            direction,
            travelled: 0.0,
            distance_travelled: 0.0,
            last_tick: fired_at,
            ended: false,
            expiry_blast,
            gravity: 0.0,
            terrain_rebounds: 0,
            post_bounce_fuse: None,
            sticky_delay: None,
            stuck: None,
            direct_effect: None,
            blast_effect: None,
            piercing: false,
            hit_actors: Vec::new(),
            piercing_impacts: Vec::new(),
            target_policy: HitTargetPolicy::default(),
            source_volley: None,
            script_entity: None,
            amplification: RayAmplification::default(),
            deflected_owner: None,
            contact_interceptors: Vec::new(),
        })
    }

    pub(crate) fn with_gravity(mut self, gravity: f32) -> Self {
        self.gravity = gravity;
        self.velocity = launch_velocity(self.direction, self.ballistics.speed);
        self
    }

    /// Advance the elapsed portion of a tick, even when it ends inside the
    /// tick due to range or lifetime. Static geometry wins only a closer hit.
    pub fn advance(
        &mut self,
        tick: u32,
        targets: &[(u32, TargetPose)],
        mut wall: impl FnMut(Vec3, Vec3, f64) -> Result<Option<f64>, IndexError>,
    ) -> Result<Option<FlightEnd>, IndexError> {
        self.advance_with_wall(tick, targets, None, |origin, direction, reach, _| {
            Ok(wall(origin, direction, reach)?.map(|distance| WallContact {
                distance,
                normal: None,
            }))
        })
    }

    #[cfg(test)]
    pub(crate) fn advance_combat<T: Clone + Into<HurtPose>>(
        &mut self,
        tick: u32,
        targets: &[(u32, T)],
        shooter: Option<(u32, HurtPose)>,
        wall: impl FnMut(Vec3, Vec3, f64, f32) -> Result<Option<SurfaceHit>, IndexError>,
    ) -> Result<Option<FlightEnd>, IndexError> {
        self.advance_combat_amplified(
            tick,
            targets,
            shooter,
            wall,
            |_, _, _| Vec::new(),
            |_| false,
        )
    }

    pub(crate) fn advance_combat_amplified<T: Clone + Into<HurtPose>>(
        &mut self,
        tick: u32,
        targets: &[(u32, T)],
        shooter: Option<(u32, HurtPose)>,
        mut wall: impl FnMut(Vec3, Vec3, f64, f32) -> Result<Option<SurfaceHit>, IndexError>,
        crossings: impl FnMut(Vec3, Vec3, f64) -> Vec<SurfaceCrossing>,
        healing: impl Fn(u32) -> bool,
    ) -> Result<Option<FlightEnd>, IndexError> {
        self.advance_with_wall_amplified(
            tick,
            targets,
            shooter,
            |origin, direction, reach, radius| {
                Ok(
                    wall(origin, direction, reach, radius)?.map(|hit| WallContact {
                        distance: hit.distance,
                        normal: Some(hit.normal),
                    }),
                )
            },
            crossings,
            &healing,
        )
    }

    fn advance_with_wall<T: Clone + Into<HurtPose>>(
        &mut self,
        tick: u32,
        targets: &[(u32, T)],
        shooter: Option<(u32, HurtPose)>,
        wall: impl FnMut(Vec3, Vec3, f64, f32) -> Result<Option<WallContact>, IndexError>,
    ) -> Result<Option<FlightEnd>, IndexError> {
        self.advance_with_wall_amplified(
            tick,
            targets,
            shooter,
            wall,
            |_, _, _| Vec::new(),
            &|_| false,
        )
    }

    fn advance_with_wall_amplified<T: Clone + Into<HurtPose>>(
        &mut self,
        tick: u32,
        targets: &[(u32, T)],
        shooter: Option<(u32, HurtPose)>,
        mut wall: impl FnMut(Vec3, Vec3, f64, f32) -> Result<Option<WallContact>, IndexError>,
        mut crossings: impl FnMut(Vec3, Vec3, f64) -> Vec<SurfaceCrossing>,
        healing: &impl Fn(u32) -> bool,
    ) -> Result<Option<FlightEnd>, IndexError> {
        if self.ended {
            return Ok(None);
        }
        let elapsed = self.last_tick.map_or(1, |last| tick.saturating_sub(last));
        if elapsed == 0 {
            return Ok(None);
        }
        let seconds = TICK_PERIOD.as_secs_f64();
        self.last_tick = Some(tick);
        if let Some(mut stuck) = self.stuck {
            let dt = f64::from(elapsed) * seconds;
            if let Some((anchor_entity, offset)) = stuck.anchor {
                if let Some((_, pose)) = targets.iter().find(|(e, _)| *e == anchor_entity) {
                    let feet = pose.clone().into().feet();
                    self.position = [
                        feet[0] + offset[0],
                        feet[1] + offset[1],
                        feet[2] + offset[2],
                    ];
                    stuck.splash_origin = self.position;
                }
            }
            self.travelled += dt;
            stuck.remaining -= dt;
            if stuck.remaining <= 0.0 {
                self.stuck = None;
                let impacts = self.splash(
                    stuck.splash_origin,
                    self.position,
                    targets,
                    shooter,
                    &mut wall,
                    healing,
                )?;
                return Ok(Some(self.finish(
                    impacts,
                    false,
                    stuck.anchor.map(|(entity, _)| entity),
                    None,
                )));
            }
            self.stuck = Some(stuck);
            return Ok(None);
        }
        let kinetic = self.gravity != 0.0 || self.ballistics.terrain_rebound.is_some();
        let steps = if kinetic { elapsed } else { 1 };
        let step_time = if kinetic {
            seconds
        } else {
            f64::from(elapsed) * seconds
        };
        for _ in 0..steps {
            let mut duration = step_time.min(self.remaining);
            while duration > 0.0 {
                let mut velocity = self.velocity;
                if self.gravity != 0.0 {
                    velocity = gravity_step(velocity, self.gravity, duration);
                }
                let speed = if kinetic {
                    norm(velocity)
                } else {
                    self.ballistics.speed
                };
                if kinetic && speed > EPSILON {
                    self.direction = velocity.map(|axis| axis / speed);
                }
                match self.advance_segment(
                    duration,
                    speed,
                    targets,
                    shooter.clone(),
                    &mut wall,
                    &mut crossings,
                    healing,
                )? {
                    Segment::Complete => {
                        if self.stuck.is_some() {
                            return Ok(None);
                        }
                        self.velocity = velocity;
                        break;
                    }
                    Segment::Rebounded(spent) => duration -= spent,
                    Segment::Ended(end) => return Ok(Some(end)),
                }
            }
        }
        Ok(None)
    }

    #[allow(clippy::too_many_arguments)]
    fn advance_segment<T: Clone + Into<HurtPose>>(
        &mut self,
        duration: f64,
        speed: f64,
        targets: &[(u32, T)],
        shooter: Option<(u32, HurtPose)>,
        mut wall: impl FnMut(Vec3, Vec3, f64, f32) -> Result<Option<WallContact>, IndexError>,
        mut crossings: impl FnMut(Vec3, Vec3, f64) -> Vec<SurfaceCrossing>,
        healing: &impl Fn(u32) -> bool,
    ) -> Result<Segment, IndexError> {
        let step = speed * duration;
        let range_left = self
            .ballistics
            .max_distance
            .map(|range| (range - self.distance_travelled).max(0.0));
        let reach = range_left.map_or(step, |range| step.min(range));
        let mut closest = None;
        if !self.piercing || !self.contact_interceptors.is_empty() {
            for (entity, target) in targets {
                if self.piercing && !self.contact_interceptors.contains(entity) {
                    continue;
                }
                if let Some(contact) = target.clone().into().contact(
                    self.position,
                    self.direction,
                    reach,
                    self.ballistics.radius,
                ) {
                    let distance = contact.hit.distance;
                    if closest.as_ref().is_none_or(|(best, _)| distance < *best) {
                        closest = Some((distance, Some((*entity, contact))));
                    }
                }
            }
        }
        let wall_hit = wall(
            self.position,
            self.direction,
            reach,
            self.ballistics.terrain_radius,
        )?
        .filter(|hit| {
            (0.0..=reach).contains(&hit.distance)
                && closest
                    .as_ref()
                    .is_none_or(|(best, _)| hit.distance < *best)
        });
        let segment_limit = wall_hit.map_or_else(
            || closest.as_ref().map_or(reach, |(distance, _)| *distance),
            |hit| hit.distance,
        );
        let mut crossed = crossings(self.position, self.direction, segment_limit);
        crossed.retain(|hit| {
            hit.distance.is_finite() && (0.0..=segment_limit).contains(&hit.distance)
        });
        crossed.sort_by(|a, b| {
            a.distance
                .total_cmp(&b.distance)
                .then_with(|| a.receiver.cmp(&b.receiver))
        });
        let mut crossed = crossed.into_iter().peekable();
        if self.piercing {
            let actor_limit = wall_hit
                .map_or(reach, |hit| hit.distance)
                .min(closest.as_ref().map_or(reach, |(distance, _)| *distance));
            let mut contacts = Vec::new();
            if let Some(direct) = self.ballistics.direct.filter(|hit| hit.amount > 0.0) {
                for &(entity, ref target) in targets {
                    if self.hit_actors.contains(&entity)
                        || self.contact_interceptors.contains(&entity)
                    {
                        continue;
                    }
                    if let Some(contact) = target.clone().into().contact(
                        self.position,
                        self.direction,
                        actor_limit,
                        self.ballistics.radius,
                    ) {
                        let distance = contact.hit.distance;
                        let point = along(self.position, self.direction, distance);
                        let critical = contact.head && direct.critical > 1.0;
                        self.hit_actors.push(entity);
                        contacts.push(Impact {
                            boost_sources: Default::default(),
                            tags: direct.tags,
                            entity,
                            distance,
                            damage: direct.damage_at(self.distance_travelled + distance, critical),
                            critical,
                            loadout: direct.loadout,
                            impulse: None,
                            geometry: Some(ImpactGeometry::Direct {
                                origin: self.position,
                                point: contact.point_on_body(point),
                                direction: self.direction,
                                normal: contact.hit.normal,
                            }),
                        });
                    }
                }
            }
            contacts.sort_by(|a, b| a.distance.total_cmp(&b.distance));
            for mut impact in contacts {
                while let Some(hit) = crossed.next_if(|hit| hit.distance <= impact.distance) {
                    self.amplification.cross(hit);
                }
                let is_healing = healing(impact.entity);
                self.amplification.apply(&mut impact, is_healing);
                self.piercing_impacts.push(impact);
            }
        }
        for crossing in crossed {
            self.amplification.cross(crossing);
        }
        if let Some(hit) = wall_hit {
            closest = Some((hit.distance, None));
        }
        let Some((distance, target)) = closest else {
            self.position = along(self.position, self.direction, reach);
            let spent = if reach < step {
                reach / speed
            } else {
                duration
            };
            self.travelled += spent;
            self.distance_travelled += reach;
            self.remaining -= spent;
            if self.remaining <= 0.0 || range_left == Some(reach) {
                let impacts = if self.expiry_blast {
                    self.splash(
                        self.position,
                        self.position,
                        targets,
                        shooter,
                        &mut wall,
                        healing,
                    )?
                } else {
                    Vec::new()
                };
                return Ok(Segment::Ended(self.finish(impacts, true, None, None)));
            }
            return Ok(Segment::Complete);
        };
        let point = along(self.position, self.direction, distance);
        let spent = if speed > EPSILON {
            distance / speed
        } else {
            0.0
        };
        if target
            .as_ref()
            .is_some_and(|(entity, _)| self.contact_interceptors.contains(entity))
        {
            self.position = point;
            self.distance_travelled += distance;
            self.travelled += spent;
            self.remaining = (self.remaining - spent).max(0.0);
            if self.gravity != 0.0 {
                self.velocity = gravity_step(self.velocity, self.gravity, spent);
            }
            return Ok(Segment::Ended(self.finish(
                Vec::new(),
                false,
                target.map(|(entity, _)| entity),
                None,
            )));
        }
        let rebound = self.ballistics.terrain_rebound.filter(|response| {
            spent > 0.0
                && spent < self.remaining
                && range_left.is_none_or(|range| distance < range)
                && self.terrain_rebounds < response.limit
        });
        if let (Some(normal), Some(rebound)) = (wall_hit.and_then(|hit| hit.normal), rebound) {
            let incident = if self.gravity == 0.0 {
                self.velocity
            } else {
                gravity_step(self.velocity, self.gravity, spent)
            };
            self.velocity = rebound.reflect(incident, normal);
            let separation = if self.ballistics.terrain_radius > 0.0 {
                f64::from(self.ballistics.terrain_radius) + REBOUND_SEPARATION
            } else {
                REBOUND_SEPARATION
            };
            self.position = along(point, normal, separation);
            self.terrain_rebounds += 1;
            self.distance_travelled += distance;
            self.travelled += spent;
            self.remaining -= spent;
            if self.terrain_rebounds == 1 {
                if let Some(fuse) = self.post_bounce_fuse {
                    self.remaining = self.remaining.min(fuse);
                    self.expiry_blast = true;
                }
            }
            return Ok(Segment::Rebounded(spent.min(duration)));
        }
        let mut impacts = Vec::new();
        if let (Some((entity, contact)), Some(direct)) = (
            target.as_ref(),
            self.ballistics.direct.filter(|hit| hit.amount > 0.0),
        ) {
            let critical = contact.head && direct.critical > 1.0;
            let mut impact = Impact {
                boost_sources: Default::default(),
                tags: direct.tags,
                entity: *entity,
                distance,
                damage: direct.damage_at(self.distance_travelled + distance, critical),
                critical,
                loadout: direct.loadout,
                impulse: None,
                geometry: Some(ImpactGeometry::Direct {
                    origin: self.position,
                    point: contact.point_on_body(point),
                    direction: self.direction,
                    normal: contact.hit.normal,
                }),
            };
            let is_healing = healing(impact.entity);
            self.amplification.apply(&mut impact, is_healing);
            impacts.push(impact);
        }
        if let Some(delay) = self
            .sticky_delay
            .filter(|_| self.ballistics.blast.is_some())
        {
            // Sticky projectile (e.g. Echo Sticky Bombs `m_12654E6E`): apply direct
            // impact immediately, adhere to the contacted target or world surface,
            // and detonate splash after the authored fuse delay.
            self.piercing_impacts.extend(impacts);
            let anchor = target.as_ref().and_then(|(entity, _)| {
                targets
                    .iter()
                    .find(|(e, _)| *e == *entity)
                    .map(|(_, pose)| {
                        let feet = pose.clone().into().feet();
                        (
                            *entity,
                            [point[0] - feet[0], point[1] - feet[1], point[2] - feet[2]],
                        )
                    })
            });
            let splash_origin = match wall_hit {
                Some(WallContact {
                    normal: Some(normal),
                    ..
                }) => along(point, normal, SURFACE_RAY_OFFSET),
                Some(_) => along(
                    self.position,
                    self.direction,
                    (distance - DISTANCE_ONLY_RAY_OFFSET).max(0.0),
                ),
                None => point,
            };
            self.position = point;
            self.velocity = [0.0; 3];
            self.distance_travelled += distance;
            self.travelled += spent;
            self.stuck = Some(StuckState {
                anchor,
                splash_origin,
                remaining: delay,
            });
            return Ok(Segment::Complete);
        }
        let origin = match wall_hit {
            // Offset perpendicular to the hit surface. At a glancing angle an
            // offset along the shot can leave the blast origin inside the ray cutoff.
            Some(WallContact {
                normal: Some(normal),
                ..
            }) => along(point, normal, SURFACE_RAY_OFFSET),
            Some(_) => along(
                self.position,
                self.direction,
                (distance - DISTANCE_ONLY_RAY_OFFSET).max(0.0),
            ),
            None => point,
        };
        impacts.extend(self.splash(point, origin, targets, shooter, &mut wall, healing)?);
        self.position = point;
        self.distance_travelled += distance;
        self.travelled += spent;
        // Only a world contact owns a surface; an actor end reports the actor
        // identity and leaves the surface to the contact point.
        let wall_normal = target
            .is_none()
            .then(|| wall_hit.and_then(|hit| hit.normal))
            .flatten();
        Ok(Segment::Ended(self.finish(
            impacts,
            false,
            target.map(|(entity, _)| entity),
            wall_normal,
        )))
    }

    fn splash<T: Clone + Into<HurtPose>>(
        &self,
        point: Vec3,
        origin: Vec3,
        targets: &[(u32, T)],
        shooter: Option<(u32, HurtPose)>,
        mut wall: impl FnMut(Vec3, Vec3, f64, f32) -> Result<Option<WallContact>, IndexError>,
        healing: &impl Fn(u32) -> bool,
    ) -> Result<Vec<Impact>, IndexError> {
        let mut impacts = Vec::new();
        if let Some(blast) = self
            .ballistics
            .blast
            .as_ref()
            .filter(|blast| blast.hit.amount > 0.0 || blast.knockback.is_some())
        {
            let targets = targets
                .iter()
                .map(|(entity, pose)| (*entity, pose.clone().into(), 1.0, 1.0));
            let shooter = shooter
                .filter(|_| blast.affects_shooter())
                .map(|(entity, pose)| {
                    (
                        entity,
                        pose,
                        blast.self_damage_scale,
                        blast.self_knockback_scale,
                    )
                });
            for (entity, pose, damage_scale, knockback_scale) in targets.chain(shooter) {
                let Some(surface) = pose.nearest_surface(point, origin) else {
                    continue;
                };
                let falloff = blast.multiplier(surface.distance);
                let damage = blast.hit.amount * falloff * damage_scale;
                let damage = if damage.is_finite() {
                    damage.max(0.0)
                } else {
                    0.0
                };
                let impulse = blast.knockback.as_ref().and_then(|knockback| {
                    knockback.delta(
                        point,
                        pose.feet(),
                        surface.distance,
                        falloff > 0.0,
                        knockback_scale,
                    )
                });
                if damage == 0.0 && impulse.is_none() {
                    continue;
                }
                if !surface.visible(|direction, reach| {
                    wall(origin, direction, reach, 0.0).map(|hit| hit.map(|hit| hit.distance))
                })? {
                    continue;
                }
                let mut impact = Impact {
                    boost_sources: Default::default(),
                    tags: blast.hit.tags,
                    entity,
                    distance: surface.distance,
                    damage,
                    critical: false,
                    loadout: blast.hit.loadout,
                    impulse,
                    geometry: Some(ImpactGeometry::Blast { origin: point }),
                };
                self.amplification.apply(&mut impact, healing(entity));
                impacts.push(impact);
            }
        }
        Ok(impacts)
    }

    fn finish(
        &mut self,
        impacts: Vec<Impact>,
        expired: bool,
        contact: Option<u32>,
        normal: Option<Vec3>,
    ) -> FlightEnd {
        self.ended = true;
        FlightEnd {
            point: self.position,
            contact,
            normal,
            travelled: self.travelled,
            impacts,
            expired,
            impact: !expired || self.expiry_blast,
        }
    }
}

pub(crate) fn posed_projectile_origin(
    node: &Node,
    body_position: Vec3,
    body_yaw: i32,
    fallback: Vec3,
    mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Vec3 {
    let offset = node
        .field("m_5EC1EB38.m_1C78B91C")
        .filter(|config| !config.is_null())
        .and_then(|config| match evaluate(config).ok()? {
            Value::Vector(offset) if offset.iter().all(|value| value.is_finite()) => Some(offset),
            _ => None,
        });
    let angle = f64::from(body_yaw) * std::f64::consts::TAU / 65_536.0;
    let forward = [angle.sin(), 0.0, angle.cos()];
    offset
        .and_then(|local| crate::script_expr::body_space_point(body_position, Some(forward), local))
        .unwrap_or(fallback)
}

/// A direct single shot uses the sampled command pose with any authored lift bias.
pub(crate) fn posed_projectile_direction(
    node: &Node,
    direction: Vec3,
    mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Option<Vec3> {
    let launch = node.field("m_5EC1EB38").filter(|config| !config.is_null());
    let kind = launch.and_then(|config| config["$"].as_str());
    if launch.is_some() && !matches!(kind, Some("STU_239B571E" | "STU_613BDDB0" | "STU_1145C42E")) {
        return None;
    }
    if let Some(aim) = node.field("m_aimID").filter(|config| !config.is_null()) {
        // Retail 1.74 weapons use aim channels 0..=3 (0/1 primary/alt, 2 thrown abilities
        // such as Biotic Grenade/Graviton/Barrier/Lamp, 3 secondary ability aim).
        if !matches!(evaluate(aim).ok()?, Value::Integer(0..=3)) {
            return None;
        }
    }
    direct_projectile_direction(launch.unwrap_or(&Json::Null), direction, evaluate)
}

pub(crate) fn direct_projectile_direction(
    launch: &Json,
    direction: Vec3,
    mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Option<Vec3> {
    let base = if let Some(axis_cfg) = launch.get("m_E2FD6F04").filter(|v| !v.is_null()) {
        match evaluate(axis_cfg).ok()? {
            Value::Vector(axis) if axis.iter().all(|c| c.is_finite()) => {
                lifted_direction(axis, 0.0).unwrap_or(direction)
            }
            _ => direction,
        }
    } else {
        direction
    };
    let lift = &launch["m_22CE7F30"];
    if lift.is_null() {
        return Some(base);
    }
    lifted_direction(base, crate::script_expr::to_float(&evaluate(lift).ok()?))
}

/// Native launch bias: float32 add to Y followed by normalization.
pub(crate) fn lifted_direction(direction: Vec3, lift: f64) -> Option<Vec3> {
    if !direction.into_iter().chain([lift]).all(f64::is_finite) {
        return None;
    }
    let [x, y, z] = direction.map(|value| value as f32);
    let y = y + lift as f32;
    let squared = (x * x + y * y) + z * z;
    if !squared.is_finite() {
        return None;
    }
    if squared < 1.175_494_35e-36 {
        return Some([-0.0, -1.0, -0.0]);
    }
    let inverse = 1.0 / f64::from(squared).sqrt();
    Some([x, y, z].map(|value| f64::from((f64::from(value) * inverse) as f32)))
}

pub(crate) fn launch_velocity(direction: Vec3, speed: f64) -> Vec3 {
    direction.map(|axis| f64::from((axis * speed) as f32))
}

pub(crate) fn gravity_step(mut velocity: Vec3, gravity: f32, duration: f64) -> Vec3 {
    velocity[1] = f64::from(velocity[1] as f32 - gravity * duration as f32);
    velocity
}

pub(crate) fn authored_gravity(
    fields: &Json,
    mut evaluate: impl FnMut(&Json) -> Result<Value, EvalError>,
) -> Result<Option<f32>, EvalError> {
    let motions = &fields["m_projectileMotions"];
    if motions.is_null() {
        return Ok(None);
    }
    let motions = motions
        .as_array()
        .ok_or(EvalError::MalformedConfig("projectile motion list"))?;
    let mut gravity = 0.0f32;
    for motion in motions {
        if motion["$"] == "STU_7A5DFFF8" {
            // Non-gravity speed/acceleration curve; gravity remains unaffected.
            continue;
        }
        if motion["$"] != "STU_E1A5B579" {
            return Err(EvalError::UnsupportedConfig(
                "projectile motion class".into(),
            ));
        }
        let disable = &motion["m_D0C4CF49"];
        if !disable.is_null() && crate::script_expr::truthy(&evaluate(disable)?) {
            continue;
        }
        let acceleration = match evaluate(&motion["m_599AB8D7"])? {
            Value::Float(value) => value as f32,
            Value::Integer(value) => value as f32,
            _ => {
                return Err(EvalError::MalformedConfig(
                    "projectile gravity acceleration",
                ));
            }
        };
        gravity += acceleration;
        if acceleration < 0.0 || !gravity.is_finite() {
            return Err(EvalError::MalformedConfig(
                "projectile gravity acceleration",
            ));
        }
    }
    Ok((gravity > 0.0).then_some(gravity))
}

#[cfg(test)]
mod tests;
