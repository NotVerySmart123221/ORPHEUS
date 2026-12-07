use super::*;

impl<'graph, 'world, 'machine> Vm<'graph, 'world, 'machine> {
    #[inline(never)]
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
        let timed_graph_duration = parent_owned_graph_duration(node);
        let position_duration = crate::script_init::shapes::timed_position_duration(node);
        let mut wave_bonus = false;
        let kind = match self.classify_state_kind(
            id,
            key,
            node,
            &mut registration,
            interval_frames,
            button_lock.is_some(),
            movement_scale.is_some(),
            timed_graph_duration.is_some(),
            position_duration.is_some(),
            &mut wave_bonus,
        ) {
            Some(kind) => kind,
            None => return Ok(()),
        };
        self.activate_state(
            id,
            key,
            node,
            kind,
            depth,
            wave_bonus,
            button_lock,
            movement_scale,
            timed_graph_duration,
            position_duration,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn classify_state_kind(
        &mut self,
        id: u16,
        key: StateKey,
        node: &Node,
        registration: &mut RegistrationChecks,
        interval_frames: Option<std::num::NonZeroU32>,
        has_button_lock: bool,
        has_movement_scale: bool,
        has_timed_graph_duration: bool,
        has_position_duration: bool,
        wave_bonus: &mut bool,
    ) -> Option<StateKind> {
        let site = self.site(id, node);
        let generic_player = self.world.admits_generic_player_runtime(site);
        if let Some(kind) = self.classify_state_stage_a(id, node, registration, generic_player) {
            return kind;
        }
        if encounter_base_state_shape(node) {
            return Some(StateKind::Plain);
        }
        if let Some(kind) = self.classify_state_stage_b(
            id,
            key,
            node,
            registration,
            generic_player,
            has_timed_graph_duration,
            has_position_duration,
            wave_bonus,
        ) {
            return kind;
        }
        if node.is_ai_weapon_fire() {
            return Some(StateKind::AiWeaponFire(None));
        }
        match node.class.as_str() {
            "STUStatescriptStateLogicalButton" => {
                return Some(StateKind::LogicalButton { down: false });
            }
            "STU_E4A30BCF" => return Some(StateKind::ButtonBlock(None)),
            _ => {}
        }
        if has_button_lock {
            return Some(StateKind::ButtonBlock(None));
        }
        if matches!(
            node.class.as_str(),
            "STUStatescriptStateStack" | "STU_A97E6999"
        ) || node.declares_stack_claim()
        {
            return Some(StateKind::Stack {
                top: false,
                under: false,
            });
        }
        match node.class.as_str() {
            "STUStatescriptStateAbility" => return Some(StateKind::Ability { flags: 0 }),
            "STU_316CFEF2" => return Some(StateKind::MovementMod),
            _ => {}
        }
        if has_movement_scale {
            return Some(StateKind::MovementMod);
        }
        if let Some(kind) = self.classify_state_stage_c(id, key, node, registration, generic_player)
        {
            return kind;
        }
        if node.declares_observe_state() {
            return Some(StateKind::Observe {
                sampled_frame: self.machine.frame,
            });
        }
        if node.target_child_binding().is_some() {
            return Some(StateKind::TrackEntities {
                sampled_frame: self.machine.frame,
            });
        }
        if let Some(period_frames) = interval_frames {
            return Some(StateKind::Interval {
                period_frames,
                next_frame: self.machine.frame.checked_add(period_frames.get()),
            });
        }
        if let Some(kind) = self.classify_state_stage_d(key, node, generic_player) {
            return Some(kind);
        }
        if generic_player && node.is_state() {
            if let Some(kind) = classify_generic_player_state(node) {
                return Some(kind);
            }
        }
        if registration.allows_runtime_fallback() && node.declares_runtime_plain_state() {
            return Some(StateKind::Plain);
        }
        if !self.machine.strict {
            self.record_tolerated_unknown(site, Issue::UnsupportedState(node.class.clone()));
            return Some(StateKind::Plain);
        }
        self.report_diagnostic(
            site,
            Issue::UnsupportedState(node.class.clone()),
            registration.rejected(),
        );
        None
    }

    fn classify_state_stage_a(
        &mut self,
        id: u16,
        node: &Node,
        registration: &mut RegistrationChecks,
        generic_player: bool,
    ) -> Option<Option<StateKind>> {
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
                if registration.shape(
                    node.is_state()
                        && !field(&node.fields, "m_678E6DC9").is_null()
                        && !field(&node.fields, "m_F8072B62").is_null(),
                ) =>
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
                        return Some(None);
                    }
                    StateKind::Registered { next: None }
                } else if generic_player && node.is_networked() && node.remote >= 0 {
                    StateKind::Registered { next: None }
                } else {
                    self.report(site, Issue::UnsupportedState(node.class.clone()));
                    return Some(None);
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
            _ => return None,
        };
        Some(Some(kind))
    }

    #[allow(clippy::too_many_arguments)]
    fn classify_state_stage_b(
        &mut self,
        id: u16,
        key: StateKey,
        node: &Node,
        registration: &mut RegistrationChecks,
        generic_player: bool,
        has_timed_graph_duration: bool,
        has_position_duration: bool,
        wave_bonus: &mut bool,
    ) -> Option<Option<StateKind>> {
        let kind = match node.class.as_str() {
            "STU_B5C87F3D" => {
                let site = self.site(id, node);
                if generic_player && node.is_state() {
                    StateKind::SpatialQuery
                } else if self.world.local_combat_context_available(site) == Some(false) {
                    StateKind::Plain
                } else {
                    self.report(site, Issue::UnsupportedState(node.class.clone()));
                    return Some(None);
                }
            }
            "STU_6CC90892" if is_self_target(node, "m_D7AC2990") && node.is_state() => {
                StateKind::SameTeamContact { registered: false }
            }
            "STUStatescriptStateCombatModFilter"
                if registration.shape(
                    asset_guid(field(&node.fields, "m_60703B1E")) == Some(0x0d80_0000_0000_0317)
                        && field(&node.fields, "m_41B10FF2").as_u64() == Some(0),
                ) =>
            {
                StateKind::OutgoingDamageFilter { registered: false }
            }
            "STU_40E05F6B" => {
                if let Some(cue) = self.world.boss_intro_cue(node) {
                    StateKind::BossIntroVoice(cue)
                } else if self.world.is_victory_voice(node) {
                    StateKind::VictoryVoice
                } else if let Some(cue) = self.world.gate_voice_cue(node) {
                    StateKind::GateVoice(cue)
                } else {
                    StateKind::VoiceStimulus
                }
            }
            "STU_DC80F7E6"
                if registration.shape(
                    self.world.outline_context_available(self.site(id, node)) == Some(false),
                ) =>
            {
                StateKind::Plain
            }
            "STU_441B50E4"
                if registration.shape(is_self_stat_timer(node)) && {
                    let site = self.site(id, node);
                    let stats_available = if is_self_target(node, "m_targets") {
                        self.world.player_stats_available(site)
                    } else {
                        self.world.player_stats_service_available(site)
                    };
                    stats_available == Some(false)
                        || (stats_available == Some(true)
                            && self.world.player_stats_sink_ready(site))
                } =>
            {
                StateKind::Plain
            }
            "STU_97B1B3EC" if node.is_state() => StateKind::AiControlSetting,
            "STU_473549CA" | "STU_CF8C7CC5" => StateKind::AiControlOverride { record: None },
            "StateFacingClaim" if node.declares_facing_claim() => StateKind::AiFacing(None),
            "STU_FC16FF45" if node.is_state() => StateKind::AiFacing(None),
            "STU_B61E6681" | "STU_CFA338CB" | "STU_600E3C59" => {
                StateKind::AiBehavior { record: None }
            }
            "STU_E88BA88B" if self.world.selects_ai_behavior(self.site(id, node)) == Some(true) => {
                StateKind::Plain
            }
            "STU_066B4605" if self.has_no_ai_control_target(id, node) => StateKind::Plain,
            "STU_066B4605" => StateKind::AiWeaponOverride { record: None },
            "STUStatescriptStateHealthPool" => {
                if registration.shape(is_health_capacity_pool(node)) {
                    StateKind::HealthCapacity
                } else if is_base_health_pool(node)
                    || named_temporary_shield(node, key.raw).is_some()
                {
                    StateKind::HealthPool { pool: None }
                } else if is_wave_health_pool(node) {
                    *wave_bonus = true;
                    StateKind::HealthPool { pool: None }
                } else if generic_player && node.is_state() {
                    StateKind::HealthPool { pool: None }
                } else {
                    return None;
                }
            }
            "STU_B7D2C9C0" => StateKind::DisplayName { binding: None },
            "STU_E56BA8D8" if registration.shape(node.is_networked() && node.remote == -1) => {
                StateKind::TargetTag {
                    effect: None,
                    target_generation: None,
                }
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
            "STU_1F5ED928" if registration.shape(has_position_duration) => StateKind::Plain,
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
                if node.game_message_id() == Some(crate::script_runtime::BOSS_PAUSE) =>
            {
                StateKind::BossPauseReceiver { receiving: false }
            }
            "STUStatescriptStateGameMessageEntry"
                if self
                    .world
                    .persistent_message_policy(self.site(id, node))
                    .is_some()
                    && crate::script_init::vm::message_state::receiver_shape(node) =>
            {
                StateKind::PersistentReceive { sender: 0 }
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
                    .shape(is_parent_owned_timed_graph(node) || has_timed_graph_duration) =>
            {
                // This class uses the base lifecycle and wire state. The
                // duration shape arms a regular state-owned timer on entry.
                StateKind::Plain
            }
            "STUStatescriptStatePhysicsExplosion" => {
                if generic_player && node.is_state() {
                    StateKind::PhysicsExplosion
                } else if registration.shape(is_static_map_explosion(self.graph(id), node, key.raw))
                {
                    let site = self.site(id, node);
                    if self.world.has_dynamic_map_rigid_bodies(site) != Some(false) {
                        self.report(site, Issue::UnsupportedState(node.class.clone()));
                        return Some(None);
                    }
                    // No map body can receive the impulse. The ordinary lifecycle
                    // still drives authored transitions and boundary projection.
                    StateKind::Plain
                } else {
                    return None;
                }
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
            _ => return None,
        };
        Some(Some(kind))
    }

    fn classify_state_stage_c(
        &mut self,
        id: u16,
        key: StateKey,
        node: &Node,
        registration: &mut RegistrationChecks,
        generic_player: bool,
    ) -> Option<Option<StateKind>> {
        let kind = match node.class.as_str() {
            "STU_9C9A422A" => StateKind::Defer,
            "STU_75D1C308"
                if node.is_networked()
                    && node.is_state()
                    && (field(&node.fields, "m_069C6F7E").as_u64() == Some(1)
                        || self
                            .world
                            .admits_generic_player_runtime(self.site(id, node))) =>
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
            "STUStatescriptStateTrackTargets" => {
                if registration.shape(node.view_track().is_some()) {
                    StateKind::ViewTargets {
                        next_sample: self.machine.frame,
                    }
                } else if registration.shape(
                    node.contact_volume_bindings().is_some()
                        || (!generic_player
                            && !field(&node.fields, "m_1B89EA79").is_null()
                            && field(&node.fields, "m_8A2905A0").is_null()),
                ) {
                    StateKind::EmptyTargets
                } else if !generic_player
                    && registration.shape(
                        !field(&node.fields, "m_08285CD6").is_null()
                            && field(&node.fields, "m_762A56C0").is_null()
                            && (!field(&node.fields, "m_8DCA77B6").is_null()
                                || !field(&node.fields, "m_05BE62DD").is_null())
                            && !field(&node.fields, "m_radius").is_null(),
                    )
                {
                    StateKind::TrackedTargets
                } else {
                    return None;
                }
            }
            "STU_691BFA55" | "STU_7CA2FBAF" => StateKind::Effect,
            "STU_23A00A53" => {
                if registration.shape(node.contact_effect_resource().is_some()) {
                    StateKind::ExplosionContact
                } else if !generic_player && node.is_state() {
                    StateKind::Plain
                } else {
                    return None;
                }
            }
            "STUStatescriptStateModifyHealth" => {
                if registration.shape(self.contact_damage_tracker(key, node).is_some()) {
                    StateKind::Plain
                } else if registration.shape(is_named_shield_decay(node, key.raw)) {
                    StateKind::NamedShieldDecay
                } else if registration.shape(is_self_shield_recharge(node, key.raw)) {
                    StateKind::ShieldRecharge
                } else if registration.shape(immediate_self_damage(node, key.raw).is_some()) {
                    StateKind::ModifyHealth
                } else if node.server_only
                    && !generic_player
                    && field(&node.fields, "m_7B2B3F5C").as_u64() == Some(1)
                    && field(field(&node.fields, "m_modifyHealth"), "m_93CDFD2F").as_u64()
                        == Some(1)
                {
                    StateKind::SummonerBeamDamage
                } else if !generic_player
                    && field(field(&node.fields, "m_modifyHealth"), "m_93CDFD2F").as_u64()
                        != Some(1)
                    && !field(field(&node.fields, "m_modifyHealth"), "m_amount").is_null()
                    && (field(&node.fields, "m_DD792FF0").is_null()
                        || (!node.server_only
                            && field(&node.fields, "m_7B2B3F5C").as_u64() == Some(1)
                            && !field(field(&node.fields, "m_modifyHealth"), "m_loadout")
                                .is_null()))
                {
                    StateKind::WitchStaffHealing
                } else if !generic_player
                    && registration.shape(
                        node.is_state()
                            && !node.is_action()
                            && (field(&node.fields, "m_modifyHealth").is_null()
                                || (field(&node.fields, "m_DD792FF0").as_u64() == Some(3)
                                    && !field(
                                        field(&node.fields, "m_modifyHealth"),
                                        "m_knockbackRings",
                                    )
                                    .is_null())),
                    )
                {
                    StateKind::ModifyHealth
                } else {
                    return None;
                }
            }
            "STU_431F3FCC" => {
                if node.server_only {
                    StateKind::Plain
                } else if !field(&node.fields, "m_3273B2AB").is_null()
                    && !field(&node.fields, "m_A76A8CF6").is_null()
                    && !field(&node.fields, "m_targets").is_null()
                    && !field(&node.fields, "m_params").is_null()
                {
                    StateKind::DeadeyeEffects
                } else if !generic_player
                    && node.is_state()
                    && node.links("m_subgraphPlug").next().is_none()
                {
                    StateKind::WitchStaffEffect
                } else {
                    return None;
                }
            }
            "STUStatescriptStateTrackRay" => {
                if registration.shape(node.tracks_ground_contact()) {
                    StateKind::GroundRay
                } else if node.is_state() {
                    StateKind::SummonerBeamRay
                } else {
                    return None;
                }
            }
            "STU_BA4C2296"
                if self.world.outline_context_available(self.site(id, node)) == Some(false) =>
            {
                StateKind::Plain
            }
            "STU_E3CEF6B9" if registration.shape(is_literal_frame_wait(node)) => {
                StateKind::WaitFrames { target: 0 }
            }
            "STU_38EE1100" if persistent_message(node).is_some() => {
                let topic = persistent_message(node).expect("checked persistent message");
                StateKind::PersistentSend(topic)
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
                    return Some(None);
                }
                StateKind::ProjectedSelfSend
            }
            "STU_38EE1100"
                if self
                    .world
                    .persistent_message_policy(self.site(id, node))
                    .is_some()
                    && crate::script_init::vm::message_state::sender_shape(node) =>
            {
                StateKind::PersistentMessageSend
            }
            "STU_38EE1100" => StateKind::SendMessage,
            // The hook line's presentation attachment state (remote mirror;
            // the effect/hardpoint operands ride the ring): same no-server-
            // presentation behaviour as a plain cosmetic entity state, and
            // it carries no m_1DEF59FA operand, so begin links nothing.
            "STUStatescriptStateCosmeticEntity" | "STU_9932D728" => StateKind::CosmeticEntity,
            "STUStatescriptStateChaseVar" => StateKind::ChaseVar,
            "STU_77E13026"
                if !field(&node.fields, "m_0647CAD7").is_null()
                    && !field(&node.fields, "m_C41A9BE2").is_null() =>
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
            "STU_CB4905E9" if !generic_player && !field(&node.fields, "m_69F4B52C").is_null() => {
                StateKind::PhaseScript
            }
            "STU_4BD2E886" if !field(&node.fields, "m_45216F79").is_null() => {
                StateKind::PhaseTransition
            }
            "STU_2F4E2E3F" => StateKind::Watch,
            _ => return None,
        };
        Some(Some(kind))
    }

    fn classify_state_stage_d(
        &self,
        key: StateKey,
        node: &Node,
        generic_player: bool,
    ) -> Option<StateKind> {
        let kind = match node.class.as_str() {
            "STU_BA2FCDEB" if node.is_state() => StateKind::SpawnSearch,
            "STU_5E805B5A" if node.is_state() => StateKind::RecentInput,
            "STU_0A6BE10E" if living_body_array_shape(node) => StateKind::LivingBodyArray,
            "STU_0A6BE10E" if node.is_state() => StateKind::Plain,
            "STUStatescriptStateWeaponVolley" => StateKind::WeaponVolley {
                volleys: 1,
                offset_ms: 0,
                ammo0: 0,
                ammo_var: None,
            },
            "STUStatescriptStateTrackTargets"
                if node.is_state()
                    && !node.is_action()
                    && (generic_player
                        || (!field(&node.fields, "m_8DCA77B6").is_null()
                            && field(&node.fields, "m_08285CD6").is_null())
                        || (!field(&node.fields, "m_762A56C0").is_null()
                            && !field(&node.fields, "m_A30B383E").is_null())) =>
            {
                StateKind::GenericTrackedTargets
            }
            "STUStatescriptStateModifyHealth"
                if node.is_state()
                    && !node.is_action()
                    && self.contact_damage_tracker(key, node).is_none()
                    && (generic_player
                        || (field(&node.fields, "m_DD792FF0").as_u64() == Some(3)
                            && !field(field(&node.fields, "m_modifyHealth"), "m_loadout")
                                .is_null())) =>
            {
                let continuous = field(&node.fields, "m_7B2B3F5C").as_u64() == Some(1)
                    || crate::script_init::vm::effects::timed_health_spread(node);
                let on_enter = !continuous
                    && matches!(field(&node.fields, "m_DD792FF0").as_u64(), Some(1 | 3));
                StateKind::GenericModifyHealth {
                    continuous,
                    on_enter,
                }
            }
            _ => return None,
        };
        Some(kind)
    }
}

fn classify_generic_player_state(node: &Node) -> Option<StateKind> {
    use crate::script_init::vm::retail_catalog::{RetailStateBehavior, classify_retail_state};
    let kind = match node.class.as_str() {
        "STUStatescriptStatePet" => StateKind::Pet { entity: None },
        "STUStatescriptStateCombatModFilter" => StateKind::CombatModFilter { registered: false },
        "STUStatescriptStateDeflectProjectiles" => StateKind::DeflectProjectiles {
            reflect: false,
            half_angle_deg: 90.0,
        },
        "STU_23A00A53"
            if node.contact_volume_bindings().is_none()
                && node.links("m_subgraphPlug").next().is_none() =>
        {
            StateKind::GenericContactSweep
        }
        "STU_23A00A53" => StateKind::Plain,
        "STU_431F3FCC" => StateKind::TargetAura { effect: 0 },
        "STU_CB4905E9" => StateKind::TargetSubScript { child: None },
        "STU_A9C4FF83" => StateKind::ConstantAccel,
        "STU_798B41F4" | "STU_92ED01D0" => StateKind::WallClimb,
        "STU_8B4B379C" => StateKind::Grapple,
        "STU_0A6BE10E" => StateKind::FilterArray,
        "STU_CF950CB5" => StateKind::RecallHistory,
        "STU_41B3FC2B" => StateKind::RecallRewind,
        "STU_C537444C" => StateKind::BallRoll { fireball: false },
        "STU_550D0C5C" | "STU_C18969E1" => StateKind::HitTracker { hit_count: 0 },
        "STUStatescriptStateRayCast" => StateKind::RayCast,
        "STU_D07EBF01" | "STU_72DDE005" | "STU_85124386" | "STU_61FE0F01" | "STU_5AFB02C7"
        | "STU_45D3C742" => StateKind::EntityAttach { target: 0 },
        "STU_3716E1D4" | "STU_D1BF5FA6" | "STU_75DE77A6" | "STU_96DB5529" | "STU_51BBFB1B"
        | "STU_9163D489" | "STU_BEAB146F" | "STU_4D076571" | "STU_E3C424E1" => {
            StateKind::ModifierControl {
                blocks_input: false,
            }
        }
        "STU_C1BA7545" => StateKind::KinematicsControl { mode: 1 },
        "STU_582E0D5F" => StateKind::KinematicsControl { mode: 2 },
        "STU_FBFF5DE7" => StateKind::KinematicsControl { mode: 3 },
        "STU_4773DA56" => StateKind::KinematicsControl { mode: 4 },
        "STU_C168636D" => StateKind::KinematicsControl { mode: 5 },
        "STU_54A1A6B6" => StateKind::KinematicsControl { mode: 6 },
        "STU_EF4C12FB" => StateKind::KinematicsControl { mode: 7 },
        "STU_1E356736" if crate::script_init::shapes::is_zero_motion_curve(node) => {
            // its impulse comes from the preceding authored velocity action.
            StateKind::Plain
        }
        "STU_6154B909" | "STU_1E356736" => StateKind::KinematicsControl { mode: 8 },
        "STU_D09BD154" => StateKind::Plain,
        "STU_43DB06B1" | "STU_41484EE1" | "STU_6C7C71D8" | "STU_C3CA88AA" => {
            StateKind::PlacementCast { valid: false }
        }
        "STU_746F8777" | "STUStatescriptStateBlinkEffect" => StateKind::TeleportEffect,
        "STU_FAC489FF" | "STU_57BDCAB6" => StateKind::ProximityTrigger { triggered: false },
        "STU_C5D842D8" => StateKind::EntityStatus { mode: 1 },
        "STU_B63ECEB8" => StateKind::EntityStatus { mode: 2 },
        "STU_75C1D62C" => StateKind::EntityStatus { mode: 3 },
        "STU_1E0773EB" | "STU_CB6C0ED7" | "STU_9700865B" => StateKind::UxPresenter,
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
        | "STU_54FEB21C" => StateKind::EntityStatus { mode: 0 },
        _ => match classify_retail_state(&node.class)? {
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
        },
    };
    Some(kind)
}
