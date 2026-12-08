//! StateScript observation sampling and callback lifecycle.

use std::sync::Arc;

use serde_json::Value as Json;

use crate::{script_expr, script_graph::Node, script_wire::Value};

use super::super::{
    machine::{Event, ObservationInput, ObservedSample, StateKey, UnavailableSample},
    shapes::{configured, field, same, source_key, stored},
    types::{InitFault, Issue, StateKind},
    world::Site,
};
use super::Vm;

pub(in crate::script_init) enum ObservationResult {
    Value(Value),
    Unavailable,
    Invalid,
}

impl<'graph, 'world, 'machine> Vm<'graph, 'world, 'machine> {
    pub(in crate::script_init) fn sample_observed_value(
        &mut self,
        key: StateKey,
    ) -> Result<bool, InitFault> {
        let id = key.instance;
        let frame = self.machine.frame;
        let Some(node) = self.graph(id).state(usize::from(key.raw)) else {
            return Ok(false);
        };
        let Some(state) = self
            .state_mut(key)
            .filter(|state| state.active && !state.ending)
        else {
            return Ok(false);
        };
        let activation = state.activation;
        state.kind = StateKind::Observe {
            sampled_frame: frame,
        };
        let site = self.site(id, node);
        let value = match self.observation_result(site, field(&node.fields, "value")) {
            ObservationResult::Value(value) => value,
            ObservationResult::Unavailable => {
                let has_hook = node
                    .field("on_unavailable")
                    .is_some_and(|plug| !plug.is_null());
                if has_hook
                    && self.state(key).is_some_and(|state| {
                        state.active && !state.ending && state.activation == activation
                    })
                {
                    self.post(
                        id,
                        Event::ObserveSample {
                            raw: key.raw,
                            activation,
                            frame,
                            available: false,
                        },
                    )?;
                    return Ok(true);
                }
                return Ok(false);
            }
            ObservationResult::Invalid => return Ok(false),
        };
        let Some(state) = self
            .state_mut(key)
            .filter(|state| state.active && !state.ending && state.activation == activation)
        else {
            return Ok(false);
        };
        let changed = state.watch_seen.as_ref() != Some(&value);
        let on_sample = node.field("on_sample").is_some_and(|plug| !plug.is_null());
        if !changed && !on_sample {
            return Ok(false);
        }
        let target = match script_expr::lvalue(field(&node.fields, "output")) {
            Ok(Some(target)) => target,
            Ok(None) => {
                self.report(
                    self.site(id, node),
                    Issue::UnsupportedField("observe output"),
                );
                return Ok(false);
            }
            Err(error) => {
                self.report(self.site(id, node), Issue::Expression(error));
                return Ok(false);
            }
        };
        state.watch_seen = Some(value.clone());
        let output = source_key(id, target);
        self.write(output, value)?;
        if changed
            && configured(node, "on_change")
            && self.is_current_observation(key, activation, frame)
        {
            self.run_observation_callback(
                ObservedSample {
                    source: key,
                    activation,
                    frame,
                    input: Some((output, self.machine.value(output, None))),
                },
                node,
                "on_change",
            )?;
        }
        if !self
            .state(key)
            .is_some_and(|state| state.active && !state.ending && state.activation == activation)
        {
            return Ok(false);
        }
        if on_sample {
            self.post(
                id,
                Event::ObserveSample {
                    raw: key.raw,
                    activation,
                    frame,
                    available: true,
                },
            )?;
            return Ok(true);
        }
        self.try_complete(key, node, 0)?;
        Ok(false)
    }

    pub(in crate::script_init) fn deliver_observed_sample(
        &mut self,
        key: StateKey,
        activation: u16,
        frame: u32,
        available: bool,
    ) -> Result<(), InitFault> {
        if !self.is_current_observation(key, activation, frame) {
            return Ok(());
        }
        let activation_is_live = |vm: &Self| {
            vm.state(key).is_some_and(|state| {
                state.active && !state.ending && state.activation == activation
            })
        };
        let Some(node) = self.graph(key.instance).state(usize::from(key.raw)) else {
            return Ok(());
        };
        if available {
            let Some(sample) = self.state(key).and_then(|state| state.watch_seen.clone()) else {
                return Ok(());
            };
            let Ok(Some(output)) = script_expr::lvalue(field(&node.fields, "output")) else {
                return Ok(());
            };
            let output = source_key(key.instance, output);
            // Other ticks and earlier plugs may have reused the output before
            // this callback reached the queue. Publish the sample through the
            // ordinary write path so existing bindings keep their priority.
            let mut visible = same(&self.machine.value(output, None), &sample);
            if !visible && !same(&stored(&self.machine.snapshot, output), &sample) {
                self.write(output, sample.clone())?;
                if !activation_is_live(self) {
                    return Ok(());
                }
                visible = same(&self.machine.value(output, None), &sample);
            }
            if visible {
                self.run_observation_callback(
                    ObservedSample {
                        source: key,
                        activation,
                        frame,
                        input: Some((output, sample)),
                    },
                    node,
                    "on_sample",
                )?;
            } else {
                self.report(self.site(key.instance, node), Issue::ObservationUnavailable);
            }
        } else {
            self.run_observation_callback(
                ObservedSample {
                    source: key,
                    activation,
                    frame,
                    input: None,
                },
                node,
                "on_unavailable",
            )?;
        }
        if activation_is_live(self) {
            self.try_complete(key, node, 0)?;
        }
        Ok(())
    }

    pub(in crate::script_init) fn is_current_observation(
        &self,
        source: StateKey,
        activation: u16,
        frame: u32,
    ) -> bool {
        frame == self.machine.frame
            && self.state(source).is_some_and(|state| {
                state.active
                    && !state.ending
                    && state.activation == activation
                    && state.kind
                        == StateKind::Observe {
                            sampled_frame: frame,
                        }
            })
    }

    pub(in crate::script_init) fn run_observation_callback(
        &mut self,
        sample: ObservedSample,
        node: &Node,
        path: &str,
    ) -> Result<(), InitFault> {
        let source = sample.source;
        self.with_observation_input(
            Some(ObservationInput {
                sample: Arc::new(sample),
                on_unavailable: UnavailableSample::CancelStart,
            }),
            |vm| {
                vm.follow(source.instance, node, path, Some(source), 0)
                    .map(|_| ())
            },
        )
    }

    pub(in crate::script_init) fn with_observation_input(
        &mut self,
        input: Option<ObservationInput>,
        run: impl FnOnce(&mut Self) -> Result<(), InitFault>,
    ) -> Result<(), InitFault> {
        let previous = std::mem::replace(&mut self.observed_input, input);
        let result = run(self);
        self.observed_input = previous;
        result
    }

    pub(in crate::script_init) fn resume_observed(
        &mut self,
        input: ObservationInput,
        run: impl FnOnce(&mut Self) -> Result<(), InitFault>,
    ) -> Result<(), InitFault> {
        if self.observation_input_available(&input.sample) {
            self.with_observation_input(Some(input), run)
        } else if input.on_unavailable == UnavailableSample::ReadCurrent {
            self.with_observation_input(None, run)
        } else {
            Ok(())
        }
    }

    pub(in crate::script_init) fn observation_input_available(
        &mut self,
        sample: &ObservedSample,
    ) -> bool {
        if !self.is_current_observation(sample.source, sample.activation, sample.frame) {
            return false;
        }
        if sample.input.as_ref().is_some_and(|(output, value)| {
            self.machine
                .links
                .get(output)
                .is_some_and(|entries| !entries.is_empty())
                && !same(&self.machine.value(*output, None), value)
        }) {
            let source = sample.source;
            if let Some(node) = self.graph(source.instance).state(usize::from(source.raw)) {
                self.report(
                    self.site(source.instance, node),
                    Issue::ObservationUnavailable,
                );
            }
            return false;
        }
        true
    }

    pub(in crate::script_init) fn observation_value(
        &mut self,
        site: Site,
        value: &Json,
    ) -> Option<Value> {
        match self.observation_result(site, value) {
            ObservationResult::Value(value) => Some(value),
            ObservationResult::Unavailable | ObservationResult::Invalid => None,
        }
    }

    pub(in crate::script_init) fn observation_result(
        &mut self,
        site: Site,
        value: &Json,
    ) -> ObservationResult {
        match self.evaluate_with_context(site, value, None, Value::Null, false) {
            Ok(value) => ObservationResult::Value(value),
            Err(
                script_expr::EvalError::UnavailableEntityPosition(_)
                | script_expr::EvalError::UnavailableEntityDirection(_)
                | script_expr::EvalError::UnavailableBodyEyePosition(_)
                | script_expr::EvalError::UnavailableBodyBone { .. }
                | script_expr::EvalError::UnavailableEntityVariable { .. }
                | script_expr::EvalError::UnavailableSpatialCandidates
                | script_expr::EvalError::UnavailableSpatialVisibility
                | script_expr::EvalError::UnavailableSpatialRayCast
                | script_expr::EvalError::UnavailableRoomEntityFacts,
            ) => {
                // A later sample can succeed as the scene updates.
                self.report(site, Issue::ObservationUnavailable);
                ObservationResult::Unavailable
            }
            Err(error) => {
                self.report(site, Issue::Expression(error));
                ObservationResult::Invalid
            }
        }
    }
}
