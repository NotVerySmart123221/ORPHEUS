//! Spatial placement cast states (`STU_6C7C71D8` wall wing-span, `STU_41484EE1`
//! vertical clearance, and point placement casts `STU_43DB06B1` / `STU_C3CA88AA`).

use super::*;

impl Vm<'_, '_, '_> {
    #[inline(never)]
    pub(in crate::script_init) fn refresh_placement_cast(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        let origin = match self.evaluate(id, node, field(&node.fields, "m_position"), None) {
            Some(Value::Vector(v)) if v.iter().all(|c| c.is_finite()) => v,
            _ => self
                .world
                .body_eye_position(site.entity)
                .or_else(|| self.world.position(site.entity))
                .unwrap_or([0.0; 3]),
        };
        let direction = match self
            .evaluate(id, node, field(&node.fields, "m_direction"), None)
            .or_else(|| self.evaluate(id, node, field(&node.fields, "m_7BA28FCB"), None))
        {
            Some(Value::Vector(v)) if v.iter().all(|c| c.is_finite()) => {
                let len = v[0].hypot(v[1]).hypot(v[2]);
                if len > 1e-4 {
                    [v[0] / len, v[1] / len, v[2] / len]
                } else {
                    self.world
                        .authored_forward(site.entity)
                        .unwrap_or([0.0, 0.0, 1.0])
                }
            }
            _ => self
                .world
                .authored_forward(site.entity)
                .or_else(|| self.world.forward(site.entity))
                .unwrap_or([0.0, 0.0, 1.0]),
        };
        let now_valid = match node.class.as_str() {
            "STU_6C7C71D8" => {
                // Wall wing-span probe: `m_692B766F` = total flanking pillar count (e.g. 4),
                // `m_8CAE4EBD` = half-span distance, `m_182435FB` / `m_2B8E9543` = +dir / -dir float counts.
                let total_flanks = self
                    .evaluate(id, node, field(&node.fields, "m_692B766F"), None)
                    .and_then(pool_number)
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .unwrap_or(4.0);
                let half_max = (total_flanks * 0.5).max(1.0);
                let half_span = self
                    .evaluate(id, node, field(&node.fields, "m_8CAE4EBD"), None)
                    .and_then(pool_number)
                    .filter(|v| v.is_finite() && *v > 0.1)
                    .unwrap_or(half_max * 1.6);
                let step = (half_span / (half_max + 0.5)).max(0.25);
                let probe_origin = [origin[0], origin[1] + 0.5, origin[2]];
                let pos_hit = self
                    .world
                    .spatial_ray_cast(site, self.machine.frame, probe_origin, direction, half_span)
                    .flatten();
                let neg_dir = [-direction[0], -direction[1], -direction[2]];
                let neg_hit = self
                    .world
                    .spatial_ray_cast(site, self.machine.frame, probe_origin, neg_dir, half_span)
                    .flatten();
                let pos_count = pos_hit.map_or(half_max, |h| {
                    ((h.distance / step) - 0.5).clamp(0.0, half_max)
                });
                let neg_count = neg_hit.map_or(half_max, |h| {
                    ((h.distance / step) - 0.5).clamp(0.0, half_max)
                });
                for (fname, val) in [
                    ("m_182435FB", Value::Float(pos_count)),
                    ("m_2B8E9543", Value::Float(neg_count)),
                ] {
                    if let Ok(Some(out_var)) = script_expr::lvalue(field(&node.fields, fname)) {
                        let target_key = source_key(id, out_var);
                        if !same(&self.machine.value(target_key, None), &val) {
                            self.write(target_key, val)?;
                        }
                    }
                }
                true
            }
            "STU_41484EE1" => {
                // Vertical pillar clearance probe: `m_AB733228` = input max height,
                // `m_179FED70` = output unobstructed height float.
                let max_height = self
                    .evaluate(id, node, field(&node.fields, "m_AB733228"), None)
                    .and_then(pool_number)
                    .filter(|v| v.is_finite() && *v > 0.1)
                    .unwrap_or(3.5);
                let probe_origin = [origin[0], origin[1] + 0.1, origin[2]];
                let hit = self
                    .world
                    .spatial_ray_cast(
                        site,
                        self.machine.frame,
                        probe_origin,
                        direction,
                        max_height,
                    )
                    .flatten();
                let clear_height = hit.map_or(max_height, |h| h.distance.clamp(0.0, max_height));
                if let Ok(Some(out_var)) = script_expr::lvalue(field(&node.fields, "m_179FED70")) {
                    let target_key = source_key(id, out_var);
                    let val = Value::Float(clear_height);
                    if !same(&self.machine.value(target_key, None), &val) {
                        self.write(target_key, val)?;
                    }
                }
                clear_height > 0.1
            }
            _ => {
                let range = ["m_BA42208A", "m_5154A0FD", "m_width"]
                    .iter()
                    .find_map(|f| {
                        self.evaluate(id, node, field(&node.fields, f), None)
                            .and_then(pool_number)
                    })
                    .filter(|r| r.is_finite() && *r > 0.5)
                    .unwrap_or(30.0)
                    .clamp(1.0, 60.0);
                let hit = self
                    .world
                    .spatial_ray_cast(site, self.machine.frame, origin, direction, range)
                    .flatten();
                let (valid, pt, norm) = if let Some(h) = hit {
                    let p = [
                        origin[0] + direction[0] * h.distance,
                        origin[1] + direction[1] * h.distance,
                        origin[2] + direction[2] * h.distance,
                    ];
                    (true, p, h.normal)
                } else {
                    let fallback_dist = range.min(12.0);
                    let p = [
                        origin[0] + direction[0] * fallback_dist,
                        self.world
                            .position(site.entity)
                            .map_or(origin[1], |pos| pos[1]),
                        origin[2] + direction[2] * fallback_dist,
                    ];
                    (true, p, [0.0, 1.0, 0.0])
                };
                for (fname, val) in [
                    ("m_B747F285", Value::Vector(pt)),
                    ("m_264326B3", Value::Vector(pt)),
                    ("m_9AC8B314", Value::Vector(norm)),
                    ("m_1EB0DDDA", Value::Bool(valid)),
                    ("m_CC27E08A", Value::Bool(valid)),
                ] {
                    if let Ok(Some(out_var)) = script_expr::lvalue(field(&node.fields, fname)) {
                        let target_key = source_key(id, out_var);
                        if !same(&self.machine.value(target_key, None), &val) {
                            self.write(target_key, val)?;
                        }
                    }
                }
                valid
            }
        };
        let was_valid = matches!(
            self.state(key).map(|s| s.kind),
            Some(StateKind::PlacementCast { valid: true })
        );
        if now_valid != was_valid {
            if let Some(state) = self.state_mut(key) {
                state.kind = StateKind::PlacementCast { valid: now_valid };
            }
            if now_valid {
                self.follow(id, node, "m_F6955E81", Some(key), 0)?;
                self.follow(id, node, "m_9B77AA38", Some(key), 0)?;
            } else {
                self.follow(id, node, "m_425337C6", Some(key), 0)?;
            }
        }
        Ok(())
    }
}
