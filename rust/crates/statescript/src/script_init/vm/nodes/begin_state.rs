use super::*;

impl<'graph, 'world, 'machine, W: World> Vm<'graph, 'world, 'machine, W> {
    pub(in crate::script_init) fn begin(
        &mut self,
        key: StateKey,
        depth: usize,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let Some(node) = self.graph(id).state(usize::from(key.raw)) else {
            self.report(
                Site {
                    entity: self.machine.snapshot.entity,
                    instance: id,
                    graph: self.graph(id).index,
                    node: None,
                },
                Issue::MissingState(key.raw),
            );
            return Ok(());
        };
        if !self.observed_server_path(id, node) {
            return Ok(());
        }
        if let Some(state) = self.state(key).filter(|state| state.active) {
            let kind = state.kind;
            if kind == StateKind::ForCode {
                self.publish_for_code(key, node)?;
            }
            if matches!(kind, StateKind::SprayPlacement(_)) {
                if let Some(state) = self.state_mut(key) {
                    state.activation = state.activation.wrapping_add(1);
                }
                return self.place_spray(key, node, depth);
            }
            if kind == StateKind::ExplosionContact {
                self.refresh_contact(key, node)?;
            }
            if kind == StateKind::PhaseScriptList {
                self.refresh_phase_scripts(key, node)?;
            }
            if let StateKind::ClientPulse { count, .. } = kind {
                let pulse = self.client_pulse(id, node, count);
                self.state_mut(key).expect("active client pulser").kind = pulse;
            }
            if configured(node, "m_0DBAFD7F") {
                match kind {
                    StateKind::Wait => {
                        self.machine
                            .queues
                            .retain(id, |_, event| event.state() != Some(key.raw));
                        self.clear_tick(key);
                        self.state_mut(key).expect("active wait").start_ms = self.machine.now_ms;
                        self.arm_wait(key, node)?;
                    }
                    StateKind::WaitFrames { .. } => self.arm_frame_wait(key, node)?,
                    _ => (),
                }
            }
            if kind == StateKind::ChaseVar && configured(node, "m_9FF96195") {
                self.finish_chase(key, depth)?;
                let now = self.machine.now_ms;
                if let Some(state) = self.state_mut(key) {
                    state.start_ms = now;
                    state.activation = state.activation.wrapping_add(1);
                }
                self.begin_chase(key, node, depth)?;
            }
            return Ok(());
        }
        let mut registration = RegistrationChecks::default();
        let interval_frames = node.interval_frames();
        let button_lock = node.button_lock();
        let movement_scale = node.movement_scale();
        let legacy_timed_graph =
            node.class == "STU_54FEB21C" && (self.graph(id).index, node.pos) == (0x01f0, 14);
        let timed_graph_duration = if legacy_timed_graph {
            None
        } else {
            parent_owned_graph_duration(node)
        };
        let position_duration = crate::script_init::shapes::timed_position_duration(node);
        let mut wave_bonus = false;
        let kind = match node.class.as_str() {
            "STUStatescriptStateCreateEntity" => {
                // Echo Duplicate (`m_AA26E7DD` -> `STU_0AC15F78` referencing target entity).
                let copy_spec = field(&node.fields, "m_AA26E7DD");
                if copy_spec.get("$").and_then(Json::as_str) == Some("STU_0AC15F78") {
                    if let Some(Value::Entity(target)) =
                        self.evaluate(id, node, field(copy_spec, "m_entity"), None)
                    {
                        if crate::script_expr::valid_entity(target) {
                            let site = self.site(id, node);
                            let _ = self.world.duplicate_target_entity(site, target);
                        }
                    }
                }
                StateKind::Plain
            }
            // These client presentation states use the base state lifecycle on the server.
            "STUStatescriptState"
            | "STU_0C3A5D53"
            | "STU_B1FA9C2A"
            | "STU_63D801B1"
            | "STU_49FE0019"
            | "STU_9D7BF987"
            | "STU_B4CD94F4"
            | "STU_90C3BCEA"
            | "STUStatescriptStateDataFlowMapping"
            | "STU_E13B30A8"
            | "STUStatescriptStateUXPresenter" => StateKind::Plain,
            // Build 104319 resolves E9485CAF through the base State typeinfo:
            // registration 160, constructor AA826B0, vtable 8B6BC800.
            "STU_E9485CAF" => StateKind::Plain,
            "STU_58E77FC5"
                if registration.shape({
                    let mode = field(&node.fields, "m_4DA577AC");
                    node.remote == -1
                        && script_expr::native_shape(mode, "STUConfigVarInt", Some("m_value"))
                        && matches!(field(mode, "m_value").as_i64(), Some(0..=3))
                }) =>
            {
                // 90CA80/90CDE0 set and clear a local animation mode. The
                // owner's state stream carries activation with no payload.
                StateKind::Plain
            }
            "STU_ABEDF4B8"
                if registration.shape(is_empty_optional_plug(
                    field(&node.fields, "m_3DE788AE"),
                    "STU_774760EA",
                )) =>
            {
                // D3FAB0/D3FC40 retain and poll client resources. Without a
                // ready output, completing the request changes no graph state.
                StateKind::Plain
            }
            "STUStatescriptStateAnimatedCamera"
                if registration.permits((self.graph(id).index, node.pos) == (0x0ca5, 43)) =>
            {
                StateKind::Plain
            }
            "STU_96333BBE" | "STU_E8D976BE" | "STU_06AB2ECE"
                if registration.shape(
                    self.world
                        .spatial_binding_owner_available(self.site(id, node))
                        == Some(false),
                ) =>
            {
                // 911920, AE03F0 and 8E3B60 return before binding or
                // evaluating authored fields if 978A30 finds no auxiliary owner.
                StateKind::Plain
            }
            "STU_D040C3EF"
                if registration.shape(
                    is_self_target(node, "m_4A5CA514")
                        && self
                            .world
                            .spatial_binding_owner_available(self.site(id, node))
                            == Some(false),
                ) =>
            {
                // 9AE1F0 returns when the auxiliary service is absent before
                // acquiring a binding. 9AB2D0 skips cleanup without a binding.
                StateKind::Plain
            }
            "STU_9028E035" | "STU_43994F1B" | "STU_93B8758C" | "STU_A875CA49"
                if registration.shape(registered_state(self.graph(id), node).is_some()) =>
            {
                StateKind::Registered { next: None }
            }
            "STU_33A46033" => {
                let site = self.site(id, node);
                if let Some(entry) = registered_state(self.graph(id), node) {
                    if entry.suppresses_model
                        && (self.machine.snapshot.instances[&id].is_server_only()
                            || !self.world.supports_static_model_protection(site))
                    {
                        self.report(
                            site,
                            Issue::UnsupportedField("static model protection context"),
                        );
                        return Ok(());
                    }
                    StateKind::Registered { next: None }
                } else if self.world.admits_generic_player_runtime(site)
                    && node.is_networked()
                    && node.remote >= 0
                {
                    StateKind::Registered { next: None }
                } else {
                    self.report(site, Issue::UnsupportedState(node.class.clone()));
                    return Ok(());
                }
            }
            "STU_9935FBC8"
                if registration.shape(registered_state(self.graph(id), node).is_some())
                    || (self
                        .world
                        .admits_generic_player_runtime(self.site(id, node))
                        && node.is_networked()
                        && node.is_state()) =>
            {
                StateKind::Registered { next: None }
            }
            // The authored zero-valued form inherits the base state reader.
            "STU_D9843704"
                if registration.shape(
                    node.is_networked() && node.remote == -1 && {
                        let value = field(&node.fields, "m_0B528B1E");
                        script_expr::native_shape(value, "STUConfigVarFloat", Some("m_value"))
                            && field(value, "m_value").as_f64() == Some(0.0)
                    },
                ) =>
            {
                StateKind::Plain
            }
            "STU_BD02E168"
                if registration.shape(is_client_subgraph_controller(self.graph(id), node))
                    || self
                        .world
                        .admits_generic_player_runtime(self.site(id, node)) =>
            {
                StateKind::Plain
            }
            // ForCodeSynced publishes to native game-code registration outside
            // the graph. Its VM plugs and empty wire payload use the base state.
            "STU_CD46AF93" | "STU_6A926B21"
                if registration.shape(
                    is_networked_for_code_synced(node)
                        || self.world.for_code_transport(self.site(id, node)) == Some(false),
                ) =>
            {
                StateKind::ForCode
            }
            // Tips register their state key with native presentation code.
            // The graph still runs the base state's plugs and lifecycle.
            "STU_F5A99B2A"
                if registration.shape(
                    node.is_networked()
                        && field(&node.fields, "m_tips")
                            .as_array()
                            .is_some_and(|tips| {
                                !tips.is_empty()
                                    && tips
                                        .iter()
                                        .all(|tip| field(tip, "$").as_str() == Some("STUTip"))
                            }),
                ) =>
            {
                StateKind::Plain
            }
            "STU_7B9E8909" => StateKind::Plain,
            "STU_6A6BBB8D" | "STU_918B3FA9" | "STU_14611C1B" | "STU_200B27C5" | "STU_D52B9026"
            | "STU_4531992F" | "STU_55F72184" | "STU_632B74B9"
                if registration.permits(self.graph(id).index == 0x0c87) =>
            {
                StateKind::Plain
            }
            "STU_724DFBC6" | "STU_531AA630"
                if registration.permits(self.graph(id).index == 0x0cf3) =>
            {
                StateKind::Plain
            }
            _ if encounter_base_state_shape(self.graph(id).index, node)
                .is_some_and(|allowed| registration.shape(allowed)) =>
            {
                StateKind::Plain
            }
            "STU_B5C87F3D" => {
                let site = self.site(id, node);
                if self.world.admits_generic_player_runtime(site) && node.is_state() {
                    StateKind::SpatialQuery
                } else if self.world.local_combat_context_available(site) == Some(false) {
                    StateKind::Plain
                } else {
                    self.report(site, Issue::UnsupportedState(node.class.clone()));
                    return Ok(());
                }
            }
            "STU_76F3EAEF"
                if registration.permits(
                    self.graph(id).index == 0x0cbc
                        && matches!(node.pos, 60 | 61 | 62 | 63 | 64 | 110),
                ) =>
            {
                StateKind::Plain
            }
            "STU_6CC90892"
                if registration.permits((self.graph(id).index, node.pos) == (0x0cbc, 129))
                    && is_self_target(node, "m_D7AC2990") =>
            {
                StateKind::SameTeamContact { registered: false }
            }
            "STUStatescriptStateCombatModFilter"
                if !self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && registration.shape(
                        asset_guid(field(&node.fields, "m_60703B1E"))
                            == Some(0x0d80_0000_0000_0317)
                            && field(&node.fields, "m_41B10FF2").as_u64() == Some(0),
                    ) =>
            {
                StateKind::OutgoingDamageFilter { registered: false }
            }
            "STU_40E05F6B" if self.graph(id).index == 0x0ce0 => {
                match self.world.boss_intro_cue(node) {
                    Some(cue) => StateKind::BossIntroVoice(cue),
                    None => StateKind::VoiceStimulus,
                }
            }
            "STU_40E05F6B"
                if (self.graph(id).index, node.pos) == (0x0c8c, 221)
                    && self.world.is_victory_voice(node) =>
            {
                StateKind::VictoryVoice
            }
            "STU_40E05F6B" if self.graph(id).index == 0x0ca7 => {
                match self.world.gate_voice_cue(node) {
                    Some(cue) => StateKind::GateVoice(cue),
                    None => StateKind::VoiceStimulus,
                }
            }
            "STU_40E05F6B" => StateKind::VoiceStimulus,
            "STU_DC80F7E6"
                if registration.shape(
                    self.world.outline_context_available(self.site(id, node)) == Some(false),
                ) =>
            {
                StateKind::Plain
            }
            "STU_441B50E4"
                if registration.shape(is_self_stat_timer(node))
                    && (self.world.player_stats_available(self.site(id, node)) == Some(false)
                        || (self.world.player_stats_available(self.site(id, node))
                            == Some(true)
                            && self.world.player_stats_sink_ready(self.site(id, node)))) =>
            {
                StateKind::Plain
            }
            "STU_97B1B3EC"
                if registration.permits((self.graph(id).index, node.pos) == (0x0c93, 26)) =>
            {
                StateKind::AiControlSetting
            }
            "STU_473549CA" | "STU_CF8C7CC5" => StateKind::AiControlOverride { record: None },
            "StateFacingClaim" if node.declares_facing_claim() => StateKind::AiFacing(None),
            "STU_FC16FF45"
                if registration.permits(matches!(
                    (self.graph(id).index, node.pos),
                    (0x0c95, 5) | (0x185d, 57)
                )) =>
            {
                StateKind::AiFacing(None)
            }
            "STU_B61E6681" | "STU_CFA338CB" | "STU_600E3C59" => {
                StateKind::AiBehavior { record: None }
            }
            "STU_E88BA88B" if self.world.selects_ai_behavior(self.site(id, node)) == Some(true) => {
                StateKind::Plain
            }
            "STU_066B4605" if self.has_no_ai_control_target(id, node) => StateKind::Plain,
            "STU_066B4605" => StateKind::AiWeaponOverride { record: None },
            "STUStatescriptStateHealthPool"
                if registration.shape((self.graph(id).index, node.pos) == (0x0c89, 5)) =>
            {
                StateKind::HealthCapacity
            }
            "STUStatescriptStateHealthPool"
                if is_base_health_pool(node) || named_temporary_shield(node, key.raw).is_some() =>
            {
                StateKind::HealthPool { pool: None }
            }
            "STUStatescriptStateHealthPool"
                if self.graph(id).index == 0x0cbc && is_wave_health_pool(node) =>
            {
                wave_bonus = true;
                StateKind::HealthPool { pool: None }
            }
            "STUStatescriptStateHealthPool"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::HealthPool { pool: None }
            }
            "STU_B7D2C9C0" => StateKind::DisplayName { binding: None },
            "STU_E56BA8D8" if registration.shape(node.is_networked() && node.remote == -1) => {
                StateKind::TargetTag { effect: None }
            }
            "STU_160F2578"
                if registration.shape(
                    static_target_operand(node).is_some()
                        || participant_filter(node).is_some()
                        || excluded_target_tags(node).is_some(),
                ) =>
            {
                StateKind::Plain
            }
            "STU_1F5ED928" if registration.shape(position_duration.is_some()) => StateKind::Plain,
            "STUStatescriptStateBooleanSwitch" => StateKind::BooleanSwitch(false),
            "STU_B591EBFE" => StateKind::DelayedSwitch {
                current: false,
                undecided: true,
            },
            "STU_DEBD057B" => StateKind::Switch { case: None },
            "STU_01178155" => StateKind::ActiveQuery,
            "STUStatescriptStateGamePadVibration" => StateKind::GamePadVibration,
            "STU_37D754C8" | "STUStatescriptStateSubScript" => StateKind::SubScript { child: None },
            "STUStatescriptStateGameMessageEntry"
                if (self.graph(id).index, node.pos) == (0x0cbc, 133) =>
            {
                StateKind::BossPauseReceiver { receiving: false }
            }
            "STUStatescriptStateGameMessageEntry" => StateKind::MessageIdle,
            "STUStatescriptStateWait" if registration.shape(is_elapsed_wait(node)) => {
                StateKind::Wait
            }
            "STUStatescriptStateShockwave" => StateKind::Shockwave { managed: false },
            "STU_861D9015" => StateKind::SprayPlacement(None),
            "STU_4C96470A" => StateKind::PlacementSelector {
                confirmed: false,
                sampled: false,
            },
            "STU_4BBC5D09" => StateKind::StaticTrace {
                origin: [0.0; 3],
                direction: [0.0; 3],
                speed: 0.0,
                length: 0.0,
                distance: 0.0,
                category: 0,
                anchor: None,
                raw_hit: None,
                face: None,
                promoted: false,
                standing: None,
            },
            "STUStatescriptStateMoveTo" => StateKind::MoveTo { movement: None },
            "STU_194D744E"
                if field(&node.fields, "m_89AABA94").as_u64() == Some(0)
                    && field(&node.fields, "m_293715CB").is_null()
                    && self.world.ai_walk_speed(self.site(id, node)).is_some() =>
            {
                StateKind::MoveTo { movement: None }
            }
            "STU_ECAEE401"
                if matches!(
                    self.evaluate(id, node, field(&node.fields, "m_6F4283C8"), None),
                    Some(Value::Integer(3))
                ) && [
                    "m_1B09389D",
                    "m_3D5F729C",
                    "m_80E8303C",
                    "m_881FC2B2",
                    "m_5D988756",
                ]
                .into_iter()
                .all(|plug| node.links(plug).next().is_none())
                    && self.world.ai_walk_speed(self.site(id, node)).is_some() =>
            {
                // This navigation group has no result edges. Its owning graph
                // observes position and releases the movement child on exit.
                StateKind::Plain
            }
            "STU_54FEB21C"
                if registration
                    .shape(is_parent_owned_timed_graph(node) || timed_graph_duration.is_some())
                    || (registration.permits(legacy_timed_graph)
                        && ["m_7C8AD485", "m_C7A42E2A", "m_F8CE386A", "m_C46403A5"]
                            .iter()
                            .all(|name| field(&node.fields, name).is_null())
                        && node.links("m_E5790891").next().is_none()) =>
            {
                // This class uses the base lifecycle and wire state. The
                // duration shape arms a regular state-owned timer on entry.
                StateKind::Plain
            }
            "STUStatescriptStatePhysicsExplosion"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::PhysicsExplosion
            }
            "STUStatescriptStatePhysicsExplosion"
                if registration.shape(is_static_map_explosion(self.graph(id), node, key.raw)) =>
            {
                let site = self.site(id, node);
                if self.world.has_dynamic_map_rigid_bodies(site) != Some(false) {
                    self.report(site, Issue::UnsupportedState(node.class.clone()));
                    return Ok(());
                }
                // No map body can receive the impulse. The ordinary lifecycle
                // still drives authored transitions and boundary projection.
                StateKind::Plain
            }
            "STU_D74D4F47" => StateKind::WaitFrames { target: 0 },
            "STU_2F07848F"
                if registration.shape(is_cinematic_time_scale_envelope(
                    self.graph(id),
                    node,
                    key.raw,
                )) =>
            {
                StateKind::CinematicTimeScale { boundary_frame: 0 }
            }
            "STU_91EF24A9" => StateKind::AiCandidate { selected: false },
            _ if node.is_ai_weapon_fire() => StateKind::AiWeaponFire(None),
            "STUStatescriptStateLogicalButton" => StateKind::LogicalButton { down: false },
            "STU_E4A30BCF" => StateKind::ButtonBlock(None),
            _ if button_lock.is_some() => StateKind::ButtonBlock(None),
            class
                if matches!(class, "STUStatescriptStateStack" | "STU_A97E6999")
                    || node.declares_stack_claim() =>
            {
                StateKind::Stack {
                    top: false,
                    under: false,
                }
            }
            "STUStatescriptStateAbility" => StateKind::Ability { flags: 0 },
            "STU_316CFEF2" => StateKind::MovementMod,
            _ if movement_scale.is_some() => StateKind::MovementMod,
            "STU_9C9A422A" => StateKind::Defer,
            "STU_75D1C308"
                if (registration
                    .permits(self.graph(id).index == 0x01f0 && matches!(node.pos, 18 | 22))
                    && field(&node.fields, "m_069C6F7E").as_u64() == Some(1)
                    && field(&node.fields, "m_54613F6A").as_u64()
                        == Some(u64::from(node.pos == 22)))
                    || (self
                        .world
                        .admits_generic_player_runtime(self.site(id, node))
                        && node.is_networked()
                        && node.is_state()) =>
            {
                // Retain the base lifecycle and the native linked wire record.
                StateKind::RollMovementParameter
            }
            "STU_3BC72DE1"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_networked()
                    && node.is_state() =>
            {
                StateKind::RollMovementParameter
            }
            "STU_96F1DBCF" if registration.shape(is_owner_movement_sampler(node)) => {
                match self.state(key).map(|state| state.kind) {
                    Some(kind @ StateKind::MovementSample { .. }) => kind,
                    _ => StateKind::MovementSample {
                        flags: 0,
                        pose_frame: None,
                        sampled_at: None,
                    },
                }
            }
            "STUStatescriptStateAnim" => StateKind::Anim,
            "STU_B9898052" => {
                let count = match self.state(key).map(|state| state.kind) {
                    Some(StateKind::ClientPulse { count, .. }) => count,
                    _ => 0,
                };
                self.client_pulse(id, node, count)
            }
            "STUStatescriptStateTrackTargets"
                if registration.shape(node.contact_volume_bindings().is_some()) =>
            {
                StateKind::EmptyTargets
            }
            "STUStatescriptStateTrackTargets"
                if registration.shape(node.view_track().is_some()) =>
            {
                StateKind::ViewTargets {
                    next_sample: self.machine.frame,
                }
            }
            // Other presentation-only trackers retain their empty wire state
            // in the Python reference (`world.tracked_targets` returns
            // NotImplemented / empty targets).
            "STUStatescriptStateTrackTargets"
                if registration.permits((self.graph(id).index, node.pos) == (0x0257, 11)) =>
            {
                StateKind::EmptyTargets
            }
            "STU_691BFA55" | "STU_7CA2FBAF" => StateKind::Effect,
            "STU_23A00A53"
                if registration
                    .permits(self.graph(id).index == 0x0043 && matches!(node.pos, 0 | 9)) =>
            {
                StateKind::Plain
            }
            "STU_23A00A53" if registration.shape(node.contact_effect_resource().is_some()) => {
                StateKind::ExplosionContact
            }
            "STUStatescriptStateModifyHealth"
                if registration.shape(self.contact_damage_tracker(key, node).is_some()) =>
            {
                StateKind::Plain
            }
            "STUStatescriptStateModifyHealth"
                if registration.shape(is_named_shield_decay(node, key.raw)) =>
            {
                StateKind::NamedShieldDecay
            }
            "STUStatescriptStateModifyHealth"
                if registration.shape(is_self_shield_recharge(node, key.raw)) =>
            {
                StateKind::ShieldRecharge
            }
            "STUStatescriptStateModifyHealth"
                if registration.shape(immediate_self_damage(node, key.raw).is_some())
                    || (registration.permits(matches!(
                        (self.graph(id).index, node.pos),
                        (0x0c89, 38 | 48) | (0x0b27, 93)
                    )) && !self
                        .world
                        .admits_generic_player_runtime(self.site(id, node))) =>
            {
                StateKind::ModifyHealth
            }
            "STUStatescriptStateTrackTargets"
                if registration.permits(matches!(
                    (self.graph(id).index, node.pos),
                    (0x0c89, 47 | 52) | (0x022f, 26 | 86)
                )) || (registration.permits(
                    self.graph(id).index == 0x006b && matches!(node.pos, 6 | 7 | 121),
                ) && !self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))) =>
            {
                StateKind::TrackedTargets
            }
            "STU_431F3FCC"
                if registration.permits((self.graph(id).index, node.pos) == (0x022f, 11)) =>
            {
                StateKind::DeadeyeEffects
            }
            "STU_431F3FCC"
                if registration.permits((self.graph(id).index, node.pos) == (0x006b, 62))
                    && !self
                        .world
                        .admits_generic_player_runtime(self.site(id, node)) =>
            {
                StateKind::WitchStaffEffect
            }
            "STUStatescriptStateModifyHealth"
                if registration.permits((self.graph(id).index, node.pos) == (0x0079, 0))
                    && !self
                        .world
                        .admits_generic_player_runtime(self.site(id, node)) =>
            {
                StateKind::WitchStaffHealing
            }
            "STUStatescriptStateTrackRay" if registration.shape(node.tracks_ground_contact()) => {
                StateKind::GroundRay
            }
            "STUStatescriptStateTrackRay"
                if registration
                    .permits(self.graph(id).index == 0x157c && matches!(node.pos, 202 | 203))
                    && node.server_only
                    && !self
                        .world
                        .admits_generic_player_runtime(self.site(id, node)) =>
            {
                StateKind::SummonerBeamRay
            }
            "STUStatescriptStateModifyHealth"
                if registration.permits((self.graph(id).index, node.pos) == (0x157c, 170))
                    && node.server_only
                    && !self
                        .world
                        .admits_generic_player_runtime(self.site(id, node)) =>
            {
                StateKind::SummonerBeamDamage
            }
            "STU_BA4C2296"
                if registration.permits((self.graph(id).index, node.pos) == (0x157c, 143))
                    && self.world.outline_context_available(self.site(id, node)) == Some(false) =>
            {
                StateKind::Plain
            }
            "STU_431F3FCC"
                if registration.permits((self.graph(id).index, node.pos) == (0x157c, 200))
                    && node.server_only =>
            {
                // This effect tracks player criteria. The NPC caster has no player stats.
                StateKind::Plain
            }
            "STU_E3CEF6B9" if registration.shape(is_literal_frame_wait(node)) => {
                StateKind::WaitFrames { target: 0 }
            }
            "STU_38EE1100"
                if node.game_message_id().is_some_and(|topic| {
                    self.graphs.is_projected_message_topic(topic)
                        || (node.is_networked()
                            && self
                                .world
                                .accepts_client_self_message(self.site(id, node), topic))
                }) =>
            {
                let site = self.site(id, node);
                let topic = node.game_message_id().unwrap_or(0);
                let explicit_projected = self.graphs.is_projected_message_topic(topic);
                let valid = script_expr::valid_entity(self.machine.snapshot.entity)
                    && !self.machine.snapshot.instances[&id].is_server_only()
                    && (is_projected_self_message(self.graph(id), node, key.raw)
                        || (!explicit_projected
                            && node.is_networked()
                            && node.is_state()
                            && is_message_recipient_set(field(&node.fields, "m_target"))
                            && node.valid_message_parameters(usize::MAX)));
                if !valid {
                    self.report(site, Issue::UnsupportedMessageRegistration);
                    return Ok(());
                }
                StateKind::ProjectedSelfSend
            }
            "STU_38EE1100" => persistent_message(self.graph(id).index, node)
                .map_or(StateKind::SendMessage, StateKind::PersistentSend),
            // The hook line's presentation attachment state (remote mirror;
            // the effect/hardpoint operands ride the ring): same no-server-
            // presentation behaviour as a plain cosmetic entity state, and
            // it carries no m_1DEF59FA operand, so begin links nothing.
            "STUStatescriptStateCosmeticEntity" | "STU_9932D728" => StateKind::CosmeticEntity,
            "STUStatescriptStateChaseVar" => StateKind::ChaseVar,
            "STU_77E13026"
                if registration.permits((self.graph(id).index, node.pos) == (0x180a, 42)) =>
            {
                StateKind::PhaseScriptList
            }
            "STU_77E13026"
                if registration.shape(
                    node.remote >= 0
                        && ["m_814F8EC3", "m_3DC6FAAA"].into_iter().all(|name| {
                            script_expr::lvalue(field(&node.fields, name))
                                .is_ok_and(|variable| variable.is_some())
                        }),
                ) =>
            {
                StateKind::Plain
            }
            "STU_CB4905E9"
                if registration.permits((self.graph(id).index, node.pos) == (0x180a, 41)) =>
            {
                StateKind::PhaseScript
            }
            "STU_4BD2E886"
                if registration.permits((self.graph(id).index, node.pos) == (0x180a, 46)) =>
            {
                StateKind::PhaseTransition
            }
            "STU_2F4E2E3F" => StateKind::Watch,
            _ if node.declares_observe_state() => StateKind::Observe {
                sampled_frame: self.machine.frame,
            },
            _ if node.target_child_binding().is_some() => StateKind::TrackEntities {
                sampled_frame: self.machine.frame,
            },
            _ if interval_frames.is_some() => {
                let period_frames = interval_frames.expect("checked authored interval");
                StateKind::Interval {
                    period_frames,
                    next_frame: self.machine.frame.checked_add(period_frames.get()),
                }
            }
            "STU_BA2FCDEB" if registration.permits(self.graph(id).index == 0x0cba) => {
                StateKind::SpawnSearch
            }
            "STU_5E805B5A" if registration.permits(self.graph(id).index == 0x0cba) => {
                StateKind::RecentInput
            }
            "STU_0A6BE10E"
                if registration.permits((self.graph(id).index, node.pos) == (0x0043, 63)) =>
            {
                StateKind::Plain
            }
            "STU_0A6BE10E"
                if registration.permits((self.graph(id).index, node.pos) == (0x0cba, 6)) =>
            {
                StateKind::LivingBodyArray
            }
            "STUStatescriptStateWeaponVolley" => StateKind::WeaponVolley {
                volleys: 1,
                offset_ms: 0,
                ammo0: 0,
                ammo_var: None,
            },
            "STUStatescriptStateTrackTargets"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::GenericTrackedTargets
            }
            "STUStatescriptStateTrackRay"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::SummonerBeamRay
            }
            "STUStatescriptStateModifyHealth"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                let continuous = field(&node.fields, "m_7B2B3F5C").as_u64() == Some(1);
                let on_enter = !continuous && field(&node.fields, "m_DD792FF0").as_u64() == Some(1);
                StateKind::GenericModifyHealth {
                    continuous,
                    on_enter,
                }
            }
            "STUStatescriptStatePet"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::Pet { entity: None }
            }
            "STUStatescriptStateCombatModFilter"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::CombatModFilter { registered: false }
            }
            "STUStatescriptStateDeflectProjectiles"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::DeflectProjectiles {
                    reflect: false,
                    half_angle_deg: 90.0,
                }
            }
            "STU_23A00A53"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::GenericContactSweep
            }
            "STU_431F3FCC"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::TargetAura { effect: 0 }
            }
            "STU_CB4905E9"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::TargetSubScript { child: None }
            }
            "STU_A9C4FF83"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::ConstantAccel
            }
            "STU_798B41F4" | "STU_92ED01D0"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::WallClimb
            }
            "STU_8B4B379C"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::Grapple
            }
            "STU_0A6BE10E"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::FilterArray
            }
            "STU_CF950CB5"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::RecallHistory
            }
            "STU_41B3FC2B"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::RecallRewind
            }
            "STU_C537444C"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::BallRoll { fireball: false }
            }
            "STU_550D0C5C" | "STU_C18969E1"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::HitTracker { hit_count: 0 }
            }
            "STUStatescriptStateRayCast"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::RayCast
            }
            "STU_D07EBF01" | "STU_72DDE005" | "STU_85124386" | "STU_61FE0F01" | "STU_5AFB02C7"
            | "STU_45D3C742"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::EntityAttach { target: 0 }
            }
            "STU_3716E1D4" | "STU_D1BF5FA6" | "STU_75DE77A6" | "STU_96DB5529" | "STU_51BBFB1B"
            | "STU_9163D489" | "STU_BEAB146F" | "STU_4D076571" | "STU_E3C424E1"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::ModifierControl {
                    blocks_input: false,
                }
            }
            "STU_C1BA7545"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::KinematicsControl { mode: 1 }
            }
            "STU_582E0D5F"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::KinematicsControl { mode: 2 }
            }
            "STU_FBFF5DE7"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::KinematicsControl { mode: 3 }
            }
            "STU_4773DA56"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::KinematicsControl { mode: 4 }
            }
            "STU_C168636D"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::KinematicsControl { mode: 5 }
            }
            "STU_54A1A6B6"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::KinematicsControl { mode: 6 }
            }
            "STU_EF4C12FB"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::KinematicsControl { mode: 7 }
            }
            "STU_6154B909" | "STU_1E356736"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::KinematicsControl { mode: 8 }
            }
            "STU_D09BD154"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::Plain
            }
            "STU_43DB06B1" | "STU_41484EE1" | "STU_6C7C71D8" | "STU_C3CA88AA"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::PlacementCast { valid: false }
            }
            "STU_746F8777" | "STUStatescriptStateBlinkEffect"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::TeleportEffect
            }
            "STU_FAC489FF" | "STU_57BDCAB6"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::ProximityTrigger { triggered: false }
            }
            "STU_C5D842D8"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::EntityStatus { mode: 1 }
            }
            "STU_B63ECEB8"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::EntityStatus { mode: 2 }
            }
            "STU_75C1D62C"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::EntityStatus { mode: 3 }
            }
            "STU_1E0773EB" | "STU_CB6C0ED7" | "STU_9700865B"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::UxPresenter
            }
            "STU_7D71FDF3"
            | "STU_757BBC46"
            | "STU_1F5ED928"
            | "STU_94DAAA8C"
            | "STU_FA98335E"
            | "STU_D75CDECC"
            | "STU_64CFBC4E"
            | "STU_4DCDA966"
            | "STU_875C9635"
            | "STU_A103C85E"
            | "STU_A6F5A33A"
            | "STU_15F1260F"
            | "STU_2D5C4AF5"
            | "STU_D1D0DED6"
            | "STUStatescriptStateAnimatedCamera"
            | "STU_BA4C2296"
            | "STU_CA861E44"
            | "STU_0DB9E66B"
            | "STU_353AF1A9"
            | "STU_54FEB21C"
                if self
                    .world
                    .admits_generic_player_runtime(self.site(id, node))
                    && node.is_state() =>
            {
                StateKind::EntityStatus { mode: 0 }
            }
            _ if self
                .world
                .admits_generic_player_runtime(self.site(id, node))
                && node.is_state()
                && crate::script_init::vm::retail_catalog::classify_retail_state(&node.class)
                    .is_some() =>
            {
                use crate::script_init::vm::retail_catalog::RetailStateBehavior;
                match crate::script_init::vm::retail_catalog::classify_retail_state(&node.class)
                    .expect("classified retail state")
                {
                    RetailStateBehavior::SubScript => StateKind::TargetSubScript { child: None },
                    RetailStateBehavior::LogicalButton => StateKind::LogicalButton { down: false },
                    RetailStateBehavior::ModifierLink => StateKind::ModifierControl {
                        blocks_input: false,
                    },
                    RetailStateBehavior::SyncVars => StateKind::SyncVars,
                    RetailStateBehavior::HeroOverride => StateKind::HeroOverride,
                    RetailStateBehavior::AiTactic => StateKind::AiTactic,
                    RetailStateBehavior::UxPresenter => StateKind::UxPresenter,
                    RetailStateBehavior::EffectState => StateKind::EntityStatus { mode: 0 },
                    RetailStateBehavior::SpatialModeState => StateKind::SpatialQuery,
                    RetailStateBehavior::FieldDrivenState => StateKind::FieldDrivenState,
                }
            }
            _ if registration.allows_runtime_fallback() && node.declares_runtime_plain_state() => {
                StateKind::Plain
            }
            _ if !self.machine.strict => {
                // runtime.py `state_type`: outside a strict component every
                // unmodeled class gets the plain base lifecycle. The state
                // stays wire-plain because the codec table carries no
                // record for such a class.
                StateKind::Plain
            }
            _ => {
                self.report_diagnostic(
                    self.site(id, node),
                    Issue::UnsupportedState(node.class.clone()),
                    registration.rejected(),
                );
                return Ok(());
            }
        };
        let previous = self.state(key);
        let activation = previous.map_or(1, |state| state.activation.wrapping_add(1));
        let buffered_press = previous.and_then(|state| state.buffered_press);
        let untrusted_native = previous.is_some_and(|state| state.untrusted_native);
        for raw in raw_indices(array_field(&node.fields, "m_exclusiveStateIndices")) {
            self.end(StateKey { instance: id, raw }, false, depth + 1)?;
            self.drop_begin(id, raw);
        }
        self.machine.snapshot_dirty = true;
        if let Some(inst) = self.machine.snapshot.instances.get_mut(&id) {
            inst.bump_revision();
        }
        self.machine.snapshot.instances[&id].states.insert(
            key.raw,
            State {
                active: true,
                activation,
                start_ms: self.machine.now_ms,
                buffered_press,
                untrusted_native,
                ..State::dormant(kind)
            },
        );
        if let Some(duration) = timed_graph_duration.or(position_duration) {
            self.arm_parent_owned_duration(key, node, duration)?;
        }
        match kind {
            StateKind::Registered { .. } => self.register_state(key, node)?,
            StateKind::GamePadVibration => self.post(id, Event::Finish(key.raw))?,
            StateKind::ForCode => self.begin_for_code(key, node)?,
            StateKind::ExplosionContact => self.refresh_contact(key, node)?,
            StateKind::ModifyHealth => self.begin_npc_health_change(key, node)?,
            StateKind::GenericModifyHealth {
                continuous,
                on_enter,
            } => {
                if continuous {
                    self.register_tick(key, self.machine.now_ms);
                } else if on_enter {
                    let applied = self.apply_generic_modify_health_on_enter(key, node)?;
                    if applied
                        && (field(&node.fields, "m_8B707686").as_u64() == Some(1)
                            || node.links("m_onFinishedPlug").next().is_some())
                    {
                        self.post(id, Event::Finish(key.raw))?;
                    } else {
                        self.register_tick(key, self.machine.now_ms);
                    }
                } else {
                    self.apply_generic_modify_health(key, node, None)?;
                    // Discrete one-shot ModifyHealth states (e.g. Piledriver `160A:15` victim loop)
                    // finish once their hit is committed so `m_onFinishedPlug` advances the loop.
                    if field(&node.fields, "m_8B707686").as_u64() == Some(1)
                        || node.links("m_onFinishedPlug").next().is_some()
                    {
                        self.post(id, Event::Finish(key.raw))?;
                    }
                }
            }
            StateKind::Pet { .. } => self.begin_pet(key, node)?,
            StateKind::CombatModFilter { .. } => self.begin_combat_mod(key, node)?,
            StateKind::DeflectProjectiles { .. } => self.begin_deflect(key, node)?,
            StateKind::GenericContactSweep => {
                self.refresh_generic_contact_sweep(key, node)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::TargetAura { .. } => {
                self.refresh_target_aura(key, node, 0)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::TargetSubScript { .. } => self.begin_target_subscript(key, node)?,
            StateKind::ConstantAccel => {
                self.tick_constant_accel(key, node, 16)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::WallClimb => {
                self.tick_wall_climb(key, node, 16)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::Grapple => self.begin_grapple(key, node)?,
            StateKind::FilterArray => {
                self.refresh_filter_array(key, node)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::RecallHistory => {
                self.tick_recall_history(key, node)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::RecallRewind => self.begin_recall_rewind(key, node)?,
            // The authored movement profile owns roll acceleration and friction.
            StateKind::BallRoll { .. } => {
                let site = self.site(id, node);
                let _ = self.world.set_ball_roll_state(site, true, 10.0);
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::SpatialQuery => self.begin_spatial_query(key, node)?,
            StateKind::PhysicsExplosion => self.begin_physics_explosion(key, node)?,
            StateKind::HitTracker { .. } => {
                self.tick_hit_tracker(key, node)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::RayCast => {
                self.refresh_ray_cast(key, node)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::EntityAttach { .. } => self.begin_entity_attach(key, node)?,
            StateKind::ModifierControl { .. } => self.begin_modifier_control(key, node)?,
            StateKind::KinematicsControl { mode } => {
                self.begin_kinematics_control(key, node, mode)?
            }
            StateKind::PlacementCast { .. } => {
                self.refresh_placement_cast(key, node)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::TeleportEffect => self.begin_teleport_effect(key, node)?,
            StateKind::ProximityTrigger { .. } => {
                self.tick_proximity_trigger(key, node)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::EntityStatus { mode } => self.begin_entity_status(key, node, mode)?,
            StateKind::UxPresenter => self.begin_ux_presenter(key, node)?,
            StateKind::SyncVars => self.begin_sync_vars(key, node)?,
            StateKind::HeroOverride => self.begin_hero_override(key, node)?,
            StateKind::AiTactic => self.begin_ai_tactic(key, node)?,
            StateKind::FieldDrivenState => self.begin_field_driven_state(key, node)?,
            StateKind::Shockwave { .. } => self.begin_shockwave(key, node)?,
            StateKind::PlacementSelector { .. } => self.begin_placement_selector(key, node)?,
            StateKind::SprayPlacement(_) => self.place_spray(key, node, depth)?,
            StateKind::MoveTo { .. } => self.begin_move_to(key, node)?,
            StateKind::StaticTrace { .. } => self.begin_static_trace(key, node)?,
            StateKind::ShieldRecharge => self.begin_shield_recharge(key, node)?,
            StateKind::NamedShieldDecay => {
                if self.update_named_shield_decay(key, node, 0)? {
                    self.register_tick(key, self.machine.now_ms);
                }
            }
            StateKind::TrackedTargets => self.refresh_tracked_targets(key, node)?,
            StateKind::GenericTrackedTargets => {
                self.refresh_generic_tracked_targets(key, node)?;
                if !array_field(&node.fields, "m_transitionPlug").is_empty() {
                    self.try_complete(key, node, depth)?;
                }
            }
            StateKind::ViewTargets { .. } => {
                self.register_tick(key, self.machine.now_ms);
                if !self.sample_view_targets(key, node)? {
                    return Ok(());
                }
            }
            StateKind::DeadeyeEffects => self.refresh_deadeye_effects(key, node)?,
            StateKind::GroundRay => self.refresh_ground_ray(key, node)?,
            StateKind::WitchStaffEffect | StateKind::WitchStaffHealing => {
                self.register_tick(key, self.machine.now_ms)
            }
            StateKind::SummonerBeamRay => self.refresh_summoner_beam_ray(key, node)?,
            StateKind::SummonerBeamDamage => self.register_tick(key, self.machine.now_ms),
            StateKind::Watch if node.class == "STU_2F4E2E3F" => {
                let site = self.site(id, node);
                if self.world.admits_generic_player_runtime(site) && site.graph == 0x0DD8 {
                    let fwd = self
                        .world
                        .forward(site.entity)
                        .or_else(|| self.world.authored_forward(site.entity))
                        .unwrap_or([0.0, 0.0, 1.0]);
                    let hlen = fwd[0].hypot(fwd[2]).max(1e-4);
                    let _ = self.world.apply_velocity_ops(
                        site,
                        self.machine.frame,
                        &[crate::script_init::VelocityOp::SetVector([
                            fwd[0] / hlen * 3.5,
                            11.5,
                            fwd[2] / hlen * 3.5,
                        ])],
                    );
                    self.follow(id, node, "m_A70DB860", Some(key), depth)?;
                }
            }
            StateKind::Plain if node.class == "STU_066B4605" => {
                // The absent AI relation finishes through the current clock's event queue.
                self.post(id, Event::Finish(key.raw))?;
            }
            StateKind::Plain if node.class == "STUStatescriptStateModifyHealth" => {
                if self.contact_damage_tracker(key, node).is_some() {
                    self.begin_contact_damage(key, node)?;
                } else if field(&node.fields, "m_7B2B3F5C").as_u64() == Some(0) {
                    if let Some(Value::Entity(target)) =
                        self.evaluate(id, node, field(&node.fields, "m_FA3ECC43"), None)
                    {
                        if script_expr::valid_entity(target) {
                            let effect = field(&node.fields, "m_modifyHealth");
                            if let Some(amount) = self
                                .evaluate(id, node, field(effect, "m_amount"), None)
                                .and_then(pool_number)
                                .filter(|amount| amount.is_finite() && *amount > 0.0)
                            {
                                let damage = field(effect, "m_93CDFD2F").as_u64() == Some(1);
                                let delta = if damage { -amount } else { amount };
                                let _ = self.world.queue_health_change(
                                    self.site(id, node),
                                    target,
                                    delta,
                                );
                            }
                        }
                    }
                }
            }
            StateKind::Plain if node.class == "STUStatescriptStateRayCast" => {
                self.run_authored_raycast(id, node, Some(key))?;
            }
            StateKind::Plain if node.class == "STU_160F2578" => {
                if !self.begin_static_target(key, node)? {
                    return Ok(());
                }
            }
            StateKind::HealthPool { .. } => self.begin_health_pool(key, node, wave_bonus)?,
            StateKind::HealthCapacity => self.check_health_capacity(key, node)?,
            StateKind::SameTeamContact { .. } => {
                let site = self.site(id, node);
                if self.world.set_same_team_contact_suppressed(site, true) {
                    self.state_mut(key).expect("active team contact state").kind =
                        StateKind::SameTeamContact { registered: true };
                } else {
                    self.report(site, Issue::UnsupportedField("same-team contact mover"));
                }
            }
            StateKind::OutgoingDamageFilter { .. } => {
                let Some(value) = self.evaluate(id, node, field(&node.fields, "m_50530EAB"), None)
                else {
                    return Ok(());
                };
                let adjustment = match value {
                    Value::Float(number) => number,
                    Value::Integer(number) => number as f64,
                    _ => f64::NAN,
                };
                let site = self.site(id, node);
                if adjustment.is_finite()
                    && self
                        .world
                        .set_outgoing_damage_filter(site, Some(adjustment))
                {
                    self.state_mut(key).expect("active damage filter").kind =
                        StateKind::OutgoingDamageFilter { registered: true };
                } else {
                    self.report(site, Issue::UnsupportedField("outgoing damage filter"));
                }
            }
            StateKind::AiControlSetting => self.update_ai_control_setting(key, node),
            StateKind::AiControlOverride { .. } => self.begin_ai_control_override(key, node)?,
            StateKind::AiFacing(_) => self.update_ai_facing(key, node, None)?,
            StateKind::AiBehavior { .. } => self.update_ai_behavior(key, node)?,
            StateKind::AiWeaponOverride { .. } => self.begin_ai_weapon_override(key, node)?,
            StateKind::TargetTag { .. } => self.begin_target_tag(key, node)?,
            StateKind::DisplayName { .. } => self.begin_display_name(key, node)?,
            StateKind::BooleanSwitch(_) => {
                let Some(value) =
                    self.evaluate(id, node, field(&node.fields, "m_condition"), Some(key))
                else {
                    return Ok(());
                };
                let current = truthy(&value);
                self.state_mut(key).expect("active switch").kind =
                    StateKind::BooleanSwitch(current);
                self.enter_branch(key, node, current, depth)?;
            }
            StateKind::DelayedSwitch { .. } => self.begin_delayed_switch(key, node, depth)?,
            StateKind::Switch { .. } => {
                let Some(case) = self.switch_case(key, node) else {
                    return Ok(());
                };
                self.state_mut(key).expect("active switch").kind = StateKind::Switch { case };
                self.follow(id, node, &case_path(case), Some(key), depth)?;
            }
            StateKind::SubScript { .. } => {
                let child = self.spawn_child(key, node)?;
                self.state_mut(key).expect("active subscript").kind =
                    StateKind::SubScript { child };
            }
            StateKind::MessageIdle | StateKind::BossPauseReceiver { .. } => {
                self.follow(id, node, "m_33DA5163", Some(key), depth)?;
            }
            StateKind::Wait => self.arm_wait(key, node)?,
            StateKind::VoiceStimulus => {
                if !self.begin_voice(key, node)? {
                    return Ok(());
                }
            }
            StateKind::BossIntroVoice(cue) => {
                self.post_after(id, u64::from(cue.delay_ms), Event::Timer(key.raw, 1))?;
            }
            StateKind::GateVoice(_) | StateKind::VictoryVoice => {
                self.post_after(id, 0, Event::Timer(key.raw, 1))?
            }
            StateKind::WaitFrames { .. } => self.arm_frame_wait(key, node)?,
            StateKind::CinematicTimeScale { .. } => self.stamp_cinematic_time_scale(key, node),
            StateKind::AiCandidate { .. } => {
                let site = self.site(id, node);
                if let Some(selected) = self.world.selects_ai_behavior(site) {
                    self.state_mut(key).expect("active AI candidate").kind =
                        StateKind::AiCandidate { selected };
                    if selected {
                        self.follow(id, node, "m_6F92F4BD", Some(key), depth)?;
                    }
                } else {
                    self.report(site, Issue::UnsupportedField("AI behavior selection"));
                }
            }
            StateKind::AiWeaponFire(_) if !self.machine.owner_dead => {
                let target = self.evaluate(id, node, field(&node.fields, "m_14EDDDA7"), None);
                let enabled = self.evaluate(id, node, field(&node.fields, "m_20BCEE62"), None);
                let slot = self.evaluate(id, node, field(&node.fields, "m_A60150E2"), None);
                if let (
                    Some(Value::Entity(target)),
                    Some(Value::Bool(true)),
                    Some(Value::Integer(slot)),
                ) = (target, enabled, slot)
                {
                    if target == self.machine.snapshot.entity && slot >= 0 {
                        self.state_mut(key).expect("active AI weapon fire").kind =
                            StateKind::AiWeaponFire(Some(slot));
                    }
                }
            }
            StateKind::LogicalButton { .. } => self.enter_button(key, node, depth)?,
            StateKind::ButtonBlock(_) => {
                let button = button_lock
                    .map(|(button, _)| button)
                    .or_else(|| self.logical_button_id(id, node, None));
                if let Some(button) = button {
                    if let Some((_, duration)) = button_lock {
                        // Resynchronizing logical buttons can synchronously end this lock.
                        if let Some(frames) = duration {
                            self.post_after(
                                id,
                                u64::from(frames.get()) * FRAME_MS,
                                Event::Finish(key.raw),
                            )?;
                        }
                        self.machine.ability_presses.retain(|_, presses| {
                            presses.retain(|press| press.button != button);
                            !presses.is_empty()
                        });
                    }
                    self.state_mut(key).expect("active button block").kind =
                        StateKind::ButtonBlock(Some(button));
                    self.machine.button_blocks[usize::from(button)] += 1;
                    self.resync_logical_buttons(Some(button), depth + 1)?;
                }
            }
            StateKind::Stack { .. } => self.begin_stack(key, node, depth)?,
            StateKind::Ability { .. } => {
                self.restart_cooldown(key, node, depth)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::Defer => {
                if let Some(priority) = self
                    .evaluate(id, node, field(&node.fields, "m_priority"), None)
                    .map(|value| script_expr::to_float(&value))
                    .filter(|value| value.is_finite())
                {
                    let pending = self.machine.deferred.entry(id).or_default();
                    pending.push((priority, key.raw));
                    // Stable ties retain registration order; delivery reverses it.
                    pending.sort_by(|a, b| {
                        a.0.partial_cmp(&b.0).expect("validated finite priorities")
                    });
                } else {
                    self.report(
                        self.site(id, node),
                        Issue::UnsupportedField("deferred priority"),
                    );
                }
            }
            StateKind::MovementMod => {
                if let Some((_, Some(frames))) = movement_scale {
                    self.post_after(
                        id,
                        u64::from(frames.get()) * FRAME_MS,
                        Event::Finish(key.raw),
                    )?;
                }
                self.refresh_movement_modifier(key, node)?;
                let has_forced_velocity = array_field(&node.fields, "m_BC5E91CF")
                    .iter()
                    .any(|config| config.get("$").and_then(Json::as_str) == Some("STU_09F9B1FE"));
                if movement_scale.is_none()
                    && (has_forced_velocity
                        || self
                            .evaluate(id, node, field(&node.fields, "m_485109CB"), Some(key))
                            .is_some_and(|value| script_expr::truthy(&value)))
                {
                    self.register_tick(key, self.machine.now_ms);
                }
            }
            StateKind::MovementSample { .. } => {
                self.update_movement_sample(key, node, depth)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::PhaseScriptList => self.refresh_phase_scripts(key, node)?,
            StateKind::PhaseScript => self.begin_phase_script(key, node)?,
            StateKind::PhaseTransition => self.arm_phase_transition(key, node)?,
            StateKind::Anim => self.arm_animation(key, node)?,
            StateKind::SendMessage
                if node.field("m_targets").is_none()
                    && node.game_message_id().is_some_and(|message| message != 0)
                    && is_message_recipient_set(field(&node.fields, "m_target")) =>
            {
                let site = self.site(id, node);
                if self.world.admits_generic_player_runtime(site) {
                    let targets_expr = field(field(&node.fields, "m_target"), "m_targets");
                    if let Some(target_val) = self.evaluate(id, node, targets_expr, Some(key)) {
                        let recipients = match target_val {
                            Value::Array(items) => items,
                            Value::Null => Vec::new(),
                            other => vec![other],
                        };
                        if let Some(message) = node.game_message_id() {
                            if let Some(parameters) = self.game_message_parameters(id, node)? {
                                for item in recipients {
                                    if let Value::Entity(entity) = item {
                                        if script_expr::valid_entity(entity) {
                                            if entity == self.machine.snapshot.entity {
                                                self.machine.queue_entries_from(
                                                    self.graphs,
                                                    None,
                                                    Some(site.entity),
                                                    message,
                                                    parameters.clone(),
                                                    self.machine.now_ms,
                                                )?;
                                            } else {
                                                let _ = self.world.queue_room_message(
                                                    site,
                                                    entity,
                                                    RoomMessage {
                                                        id: message,
                                                        parameters: parameters.clone(),
                                                    },
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else {
                    // A state-managed recipient set is a registration, not an
                    // expression for the ordinary one-shot message path.
                    self.report(site, Issue::UnsupportedMessageRegistration);
                }
            }
            StateKind::SendMessage => {
                self.send_game_message(id, node)?;
            }
            StateKind::PersistentSend(message)
                if self.graph(id).index == 0x0c8c && matches!(node.pos, 17 | 18 | 83 | 126) =>
            {
                if let Some(parameters) = self.game_message_parameters(id, node)? {
                    self.machine.queue_entries_from(
                        self.graphs,
                        None,
                        Some(self.machine.snapshot.entity),
                        message,
                        parameters,
                        self.machine.now_ms,
                    )?;
                }
            }
            StateKind::CosmeticEntity => self.begin_cosmetic(key, node, depth)?,
            StateKind::ChaseVar => self.begin_chase(key, node, depth)?,
            StateKind::Observe { .. } | StateKind::TrackEntities { .. } => {
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::Interval { next_frame, .. } => self.schedule_interval(key, next_frame)?,
            StateKind::Watch => {
                let seen = self.evaluate(id, node, field(&node.fields, "m_B7A3CF78"), Some(key));
                self.state_mut(key).expect("active Watch").watch_seen = seen;
            }
            StateKind::SpawnSearch => self.begin_spawn_search(key, node)?,
            StateKind::RecentInput => (),
            StateKind::LivingBodyArray => {
                if !living_body_array_shape(node) {
                    self.report(
                        self.site(id, node),
                        Issue::UnsupportedField("encounter body array filter"),
                    );
                    return Ok(());
                }
                self.refresh_living_body_array(key)?;
                self.register_tick(key, self.machine.now_ms);
            }
            StateKind::WeaponVolley { .. } => self.begin_volley(key, node, depth)?,
            StateKind::Plain
            | StateKind::ProjectedSelfSend
            | StateKind::PersistentSend(_)
            | StateKind::Effect
            | StateKind::ClientPulse { .. }
            | StateKind::EmptyTargets
            | StateKind::ActiveQuery
            | StateKind::RollMovementParameter
            | StateKind::AiWeaponFire(_) => (),
        }
        if self
            .world
            .admits_generic_player_runtime(self.site(id, node))
        {
            if node.class == "STU_54FEB21C"
                && timed_graph_duration.is_none()
                && (node.links("m_onFinishedPlug").next().is_some()
                    || node.links("m_onEndPlug").next().is_some()
                    || field(&node.fields, "m_0B1AA8CA").is_null())
            {
                self.post(id, Event::Finish(key.raw))?;
            } else if node.class == "STU_CA861E44" {
                let site = self.site(id, node);
                if let Some(Value::Entity(target)) =
                    self.evaluate(id, node, field(&node.fields, "m_C98661CF"), Some(key))
                {
                    if script_expr::valid_entity(target) {
                        let _ = self.world.request_possess_entity(site, target);
                    }
                }
            }
        }
        self.follow(id, node, "m_onBeginPlug", Some(key), depth)?;
        self.follow(id, node, "m_subgraphPlug", Some(key), depth)?;
        self.try_complete(key, node, depth)
    }
}
