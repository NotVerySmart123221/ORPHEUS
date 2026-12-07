//! Owner controller and remote team-entry frames for the 104319 hero select.

use std::{collections::BTreeMap, io};

use crate::{
    bits::BitWriter,
    script_graph::{Graph, GraphStore, asset_guid, graph_asset_index},
    script_wire::{
        Instance, InstanceVariableDelta, Layout, Value, Variables, WireError, owner_full,
        owner_state_delta, owner_variable_delta, remote_full, subscript,
    },
};

const ALLOW_SELECT: u32 = 8419;
const ASSEMBLING: u32 = 25377;
const HIDE_ASSEMBLE: u32 = 8535;
const OPEN_SELECT: u32 = 2438;
const SELECT_SHOWN: u32 = 31435;
const CURRENT_HERO: u32 = 940;
const PICKED: u32 = 2114;
const PICKED_HERO: u32 = 13161;
const OBJECTIVE_TEXT: u32 = 8975;
const OBJECTIVE_COLOR_TEAM: u32 = 6999;

#[derive(Clone, Copy, Debug)]
struct StateSlot {
    index: u16,
    wire: usize,
}

#[derive(Clone, Copy, Debug)]
struct Hud {
    layout: Layout,
    root_state: StateSlot,
    shared_vars: usize,
}

/// Retail 288B hero-select lock: a BooleanSwitch whose true branch is a Stack
/// holding `OPEN_SELECT = false` (plus its networked client-only host). While
/// it is active the client cannot open its own hero picker locally.
#[derive(Clone, Copy, Debug)]
struct SelectLock {
    switch: StateSlot,
    stack: StateSlot,
    host: Option<StateSlot>,
}

/// Loaded layouts keep filtered owner positions separate from raw parent state IDs.
#[derive(Clone, Copy, Debug)]
pub struct Controller {
    root: Layout,
    host: Layout,
    screen: Layout,
    entry: Layout,
    hud: Option<Hud>,
    parent: Option<(Layout, StateSlot)>,
    allow: usize,
    allow_sync: usize,
    root_sync: usize,
    root_states: usize,
    hero_select: usize,
    start_host: StateSlot,
    start_screen: StateSlot,
    start_entry: StateSlot,
    assembling: usize,
    screen_sync: usize,
    screen_states: usize,
    assembling_sync: usize,
    select_lock: Option<SelectLock>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ControllerFrame<'a> {
    pub select_open: bool,
    pub skins: bool,
    pub hide_assemble: bool,
    pub disallow_select: bool,
    /// Lock the 288B picker (retail outside-spawn / near-console behaviour).
    pub select_locked: bool,
    /// Extra presence bits of the root controller, such as notice switches.
    pub presence: Option<&'a BTreeMap<usize, Value>>,
    pub hero: Option<u64>,
    pub confirmed_hero: Option<u64>,
    pub send_selection: bool,
    pub objective: Option<(u64, u8)>,
}

impl Controller {
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn fixture_for_owner_admission() -> Self {
        let layout = |graph, owner_slots| Layout {
            graph,
            owner_slots,
            remote_slots: 0,
            presence_slots: 1,
        };
        let first = StateSlot { index: 0, wire: 0 };
        let second = StateSlot { index: 1, wire: 1 };
        Self {
            root: layout(720, 2),
            host: layout(721, 2),
            screen: layout(722, 0),
            entry: layout(723, 0),
            hud: None,
            parent: None,
            allow: 0,
            allow_sync: 0,
            root_sync: 1,
            root_states: 0,
            hero_select: first.wire,
            start_host: second,
            start_screen: first,
            start_entry: second,
            assembling: 0,
            screen_sync: 1,
            screen_states: 0,
            assembling_sync: 0,
            select_lock: None,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn fixture_for_test() -> Self {
        let empty_layout = Layout {
            graph: 0,
            owner_slots: 0,
            remote_slots: 0,
            presence_slots: 0,
        };
        let slot = StateSlot { index: 0, wire: 0 };
        Self {
            root: empty_layout,
            host: empty_layout,
            screen: empty_layout,
            entry: empty_layout,
            hud: None,
            parent: None,
            allow: 0,
            allow_sync: 0,
            root_sync: 1,
            root_states: 0,
            hero_select: 0,
            start_host: slot,
            start_screen: slot,
            start_entry: slot,
            assembling: 0,
            screen_sync: 1,
            screen_states: 0,
            assembling_sync: 0,
            select_lock: None,
        }
    }

    pub fn load(graphs: &GraphStore, mode_guid: u64) -> io::Result<Self> {
        let controller_id = graphs
            .mode_scripts(mode_guid)
            .and_then(|mode| {
                mode.teams
                    .get(&0)
                    .or_else(|| mode.teams.get(&1))
                    .and_then(|team| team.controller)
            })
            .or_else(|| fallback_pvp_controller_graph(graphs))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "missing controller graph for selected mode",
                )
            })?;
        let candidate = graph(graphs, controller_id)?;
        let (root, parent) = if presence_bit(candidate, ALLOW_SELECT).is_ok() {
            (candidate, None)
        } else {
            let (wrapper_state, inner) = subscript_children(graphs, candidate)
                .find(|(_, child_only, child)| {
                    !*child_only && presence_bit(child, ALLOW_SELECT).is_ok()
                })
                .map(|(state, _, child)| (state, child))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "missing common controller SubScript on mode controller wrapper",
                    )
                })?;
            (
                inner,
                Some((
                    layout(candidate)?,
                    owner_slot(candidate, wrapper_state as u16)?,
                )),
            )
        };
        let hero_select = root
            .states
            .iter()
            .enumerate()
            .find_map(|(state, &pos)| {
                let node = root.node(pos?)?;
                (node.class == "STU_0E913A0B"
                    && node
                        .field("m_0FC04765.m_identifier")
                        .and_then(serde_json::Value::as_u64)
                        == Some(u64::from(ALLOW_SELECT)))
                .then_some(state)
            })
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "missing hero-select gate state on controller graph",
                )
            })?;
        let (start_host, host, start_screen, screen, start_entry, entry) =
            subscript_children(graphs, root)
                .filter(|(_, client_only, _)| !*client_only)
                .find_map(|(host_state, _, host)| {
                    let mut screen = None;
                    let mut entry = None;
                    for (child_state, child_client_only, child) in subscript_children(graphs, host)
                    {
                        if child_client_only {
                            continue;
                        }
                        if screen.is_none() && presence_bit(child, ASSEMBLING).is_ok() {
                            screen = Some((child_state, child));
                        } else if entry.is_none()
                            && child.presence_vars().next().is_none()
                            && child.states.len() <= 4
                        {
                            entry = Some((child_state, child));
                        }
                    }
                    let ((screen_state, screen), (entry_state, entry)) = (screen?, entry?);
                    Some((host_state, host, screen_state, screen, entry_state, entry))
                })
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "missing hero-select host SubScript chain on controller graph",
                    )
                })?;
        let hud = subscript_children(graphs, root)
            .filter(|(_, client_only, _)| !*client_only)
            .find_map(|(hud_state, _, hud_graph)| {
                let is_weapon_hud = hud_graph.sync_vars.iter().any(|v| v.0 == Some(18405))
                    && hud_graph.sync_vars.iter().any(|v| v.0 == Some(17906));
                if !is_weapon_hud {
                    return None;
                }
                let shared_vars_state =
                    hud_graph.states.iter().enumerate().find_map(|(s, &pos)| {
                        (hud_graph.node(pos?)?.class == "STU_9D7BF987").then_some(s)
                    })?;
                Some((hud_state, hud_graph, shared_vars_state))
            })
            .map(|(hud_state, hud_graph, shared_vars_state)| {
                Ok::<_, io::Error>(Hud {
                    layout: layout(hud_graph)?,
                    root_state: owner_slot(root, hud_state as u16)?,
                    shared_vars: owner_slot(hud_graph, shared_vars_state as u16)?.wire,
                })
            })
            .transpose()?;
        let assembling = presence_bit(screen, ASSEMBLING)?;
        let assembling_sync = screen
            .presence_vars()
            .nth(assembling)
            .expect("validated screen slot")
            .0;
        let allow = presence_bit(root, ALLOW_SELECT)?;
        let allow_sync = root
            .presence_vars()
            .nth(allow)
            .expect("validated root allow slot")
            .0;
        Ok(Self {
            root: layout(root)?,
            host: layout(host)?,
            screen: layout(screen)?,
            entry: layout(entry)?,
            hud,
            parent,
            allow,
            allow_sync,
            root_sync: root.sync_vars.len(),
            root_states: root.states.len(),
            hero_select: owner_slot(root, hero_select as u16)?.wire,
            start_host: owner_slot(root, start_host as u16)?,
            start_screen: owner_slot(host, start_screen as u16)?,
            start_entry: owner_slot(host, start_entry as u16)?,
            assembling,
            screen_sync: screen.sync_vars.len(),
            screen_states: screen.states.len(),
            assembling_sync,
            select_lock: select_lock(screen),
        })
    }

    pub(crate) fn has_select_lock(&self) -> bool {
        self.select_lock.is_some()
    }

    fn screen_id(&self) -> u16 {
        if self.parent.is_some() { 4 } else { 3 }
    }

    /// Owner delta that starts (`locked`) or stops the retail 288B picker lock.
    pub(crate) fn select_lock_delta(
        &self,
        command_frame: u32,
        locked: bool,
    ) -> Result<Option<BitWriter>, WireError> {
        let Some(lock) = self.select_lock else {
            return Ok(None);
        };
        let mut states = BTreeMap::new();
        states.insert(usize::from(lock.switch.index), Some(switch_payload(locked)));
        states.insert(
            usize::from(lock.stack.index),
            locked.then(stack_top_payload),
        );
        if let Some(host) = lock.host {
            states.insert(usize::from(host.index), locked.then(BitWriter::new));
        }
        owner_state_delta(
            command_frame,
            self.screen_id(),
            self.screen_sync,
            self.screen_states,
            &states,
        )
        .map(Some)
    }

    /// Owner full frame: root controller, 288A, 288B, optional HUD, and team entry.
    pub fn controller_frame(
        &self,
        command_frame: u32,
        input: ControllerFrame<'_>,
    ) -> Result<BitWriter, WireError> {
        let mut instances = Vec::with_capacity(5);
        let root_id = if let Some((layout, slot)) = self.parent {
            let mut parent = Instance::new(1, layout, None);
            parent.states.insert(slot.wire, subscript(2));
            instances.push(parent);
            2
        } else {
            1
        };
        let mut root = Instance::new(
            root_id,
            self.root,
            self.parent.map(|(_, slot)| (1, slot.index)),
        );
        root.presence
            .insert(self.allow, Value::Bool(!input.disallow_select));
        if let Some(extra) = input.presence {
            root.presence
                .extend(extra.iter().map(|(&slot, value)| (slot, value.clone())));
        }
        root.states.insert(self.hero_select, BitWriter::new());
        let host_id = root_id + 1;
        let screen_id = root_id + 2;
        root.states.insert(self.start_host.wire, subscript(host_id));

        let entry_id = root_id + if self.hud.is_some() { 4 } else { 3 };
        let mut host = Instance::new(host_id, self.host, Some((root_id, self.start_host.index)));
        host.states
            .insert(self.start_screen.wire, subscript(screen_id));
        host.states
            .insert(self.start_entry.wire, subscript(entry_id));
        let mut screen = Instance::new(
            screen_id,
            self.screen,
            Some((host_id, self.start_screen.index)),
        );
        if input.skins {
            screen.presence.insert(self.assembling, Value::Bool(true));
        }
        screen.variables = screen_variables(input, false);
        if let Some(lock) = self.select_lock.filter(|_| input.select_locked) {
            screen.states.insert(lock.switch.wire, switch_payload(true));
            screen.states.insert(lock.stack.wire, stack_top_payload());
            if let Some(host) = lock.host {
                screen.states.insert(host.wire, BitWriter::new());
            }
        }
        let entry = Instance::new(
            entry_id,
            self.entry,
            Some((host_id, self.start_entry.index)),
        );

        let hud = self.hud.map(|hud| {
            let id = root_id + 3;
            root.states.insert(hud.root_state.wire, subscript(id));
            let mut instance = Instance::new(id, hud.layout, Some((root_id, hud.root_state.index)));
            instance.states.insert(hud.shared_vars, BitWriter::new());
            instance
        });
        instances.extend([root, host, screen]);
        instances.extend(hud);
        instances.push(entry);

        owner_full(command_frame, &instances, &selection_variables(input))
    }

    pub(crate) fn allow_select_delta(
        &self,
        command_frame: u32,
        allow: bool,
    ) -> Result<BitWriter, WireError> {
        let value = Value::Bool(allow);
        let root_id = if self.parent.is_some() { 2 } else { 1 };
        owner_variable_delta(
            command_frame,
            &Variables::new(),
            Some(InstanceVariableDelta {
                id: root_id,
                sync_slots: self.root_sync,
                state_slots: self.root_states,
                sync: Some((self.allow_sync, &value)),
                variables: &Variables::new(),
            }),
        )
    }

    pub fn selection_delta(
        &self,
        command_frame: u32,
        input: ControllerFrame<'_>,
        update_assembling: bool,
    ) -> Result<BitWriter, WireError> {
        let value = Value::Bool(input.skins);
        owner_variable_delta(
            command_frame,
            &selection_variables(input),
            Some(InstanceVariableDelta {
                id: if self.parent.is_some() { 4 } else { 3 },
                sync_slots: self.screen_sync,
                state_slots: self.screen_states,
                sync: update_assembling.then_some((self.assembling_sync, &value)),
                variables: &screen_variables(input, true),
            }),
        )
    }

    /// A remote 288D root and the three entity variables used by team selection.
    pub fn team_entry_frame(&self, hero: Option<u64>) -> Result<BitWriter, WireError> {
        team_entry(self.entry, hero)
    }
}

fn screen_variables(input: ControllerFrame<'_>, delta: bool) -> Variables {
    let mut variables = Variables::new();
    if delta || input.hide_assemble || input.send_selection {
        variables.insert(HIDE_ASSEMBLE, Value::Bool(input.hide_assemble));
    }
    if let Some((text, team)) = input.objective {
        variables.insert(OBJECTIVE_TEXT, Value::Asset(text));
        variables.insert(OBJECTIVE_COLOR_TEAM, Value::Integer(i64::from(team)));
    } else if delta && input.send_selection {
        variables.insert(OBJECTIVE_TEXT, Value::Null);
        variables.insert(OBJECTIVE_COLOR_TEAM, Value::Null);
    }
    variables
}

fn selection_variables(input: ControllerFrame<'_>) -> Variables {
    let mut variables = Variables::from([
        (OPEN_SELECT, Value::Bool(input.select_open)),
        (SELECT_SHOWN, Value::Bool(input.select_open)),
    ]);
    if let Some(hero) = input.hero.filter(|&hero| hero != 0) {
        variables.insert(CURRENT_HERO, Value::Asset(hero));
    } else if input.send_selection {
        variables.insert(CURRENT_HERO, Value::Asset(0));
    }
    if input.send_selection {
        variables.insert(PICKED, Value::Bool(input.confirmed_hero.is_some()));
        variables.insert(PICKED_HERO, Value::Asset(input.confirmed_hero.unwrap_or(0)));
    }
    variables
}

fn team_entry(layout: Layout, hero: Option<u64>) -> Result<BitWriter, WireError> {
    let entry = Instance::new(1, layout, None);
    let hero = hero.filter(|&hero| hero != 0);
    let mut variables = Variables::new();
    if let Some(hero) = hero {
        variables.insert(CURRENT_HERO, Value::Asset(hero));
    }
    variables.insert(PICKED, Value::Bool(hero.is_some()));
    if let Some(hero) = hero {
        variables.insert(PICKED_HERO, Value::Asset(hero));
    }
    // Bool and Asset have the same representation in compact and explicit frames.
    remote_full(&[entry], &variables)
}

fn graph(graphs: &GraphStore, index: u32) -> io::Result<&Graph> {
    graphs.graph(index).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("missing controller graph {index:04X}"),
        )
    })
}

fn subscript_children<'a>(
    graphs: &'a GraphStore,
    parent: &'a Graph,
) -> impl Iterator<Item = (usize, bool, &'a Graph)> {
    parent
        .states
        .iter()
        .enumerate()
        .filter_map(move |(state, &pos)| {
            let node = parent.node(pos?)?;
            if node.class != "STU_37D754C8" {
                return None;
            }
            let child_index = node
                .field("m_36F7B64C.m_36F7B64C.m_C974E369.m_graph")
                .and_then(asset_guid)
                .and_then(graph_asset_index)?;
            let child = graphs.graph(child_index)?;
            Some((state, node.client_only, child))
        })
}

fn fallback_pvp_controller_graph(graphs: &GraphStore) -> Option<u32> {
    graphs
        .find_graph(|graph| {
            presence_bit(graph, ALLOW_SELECT).is_ok()
                && subscript_children(graphs, graph).any(|(_, client_only, child)| {
                    client_only && child.nodes.iter().any(|node| node.class == "STU_9D7BF987")
                })
        })
        .or_else(|| graphs.find_graph(|graph| presence_bit(graph, ALLOW_SELECT).is_ok()))
        .map(|graph| graph.index)
}

/// Owner payload of a `switch` state (after the active bit).
fn switch_payload(current: bool) -> BitWriter {
    let mut out = BitWriter::new();
    out.bit(current);
    out
}

/// Owner payload of a winning `stack` contribution: `top = 1, under = 0`.
fn stack_top_payload() -> BitWriter {
    let mut out = BitWriter::new();
    out.bit(true);
    out.bit(false);
    out
}

/// Locate the retail lock in the hero-select screen graph by structure:
/// a BooleanSwitch whose true subgraph is a Stack contributing
/// `OPEN_SELECT = false`, and that Stack's networked subgraph host.
fn select_lock(screen: &Graph) -> Option<SelectLock> {
    let as_index = |value: &serde_json::Value| value.as_u64().and_then(|v| u16::try_from(v).ok());
    for raw in 0..screen.states.len() {
        let Some(node) = screen.state(raw) else {
            continue;
        };
        if node.class != "STUStatescriptStateBooleanSwitch" || !node.is_networked() {
            continue;
        }
        let Some(branch) = node
            .field("m_trueSubgraphPlug.m_FF3DAF1E")
            .and_then(serde_json::Value::as_array)
        else {
            continue;
        };
        for stack_raw in branch.iter().filter_map(as_index) {
            let Some(stack) = screen.state(usize::from(stack_raw)) else {
                continue;
            };
            let holds_closed = stack.class == "STUStatescriptStateStack"
                && stack.is_networked()
                && stack
                    .field("m_out_Var.m_identifier")
                    .and_then(serde_json::Value::as_u64)
                    == Some(u64::from(OPEN_SELECT))
                && stack
                    .field("m_value.m_value")
                    .and_then(serde_json::Value::as_u64)
                    == Some(0);
            if !holds_closed {
                continue;
            }
            let host = stack
                .field("m_subgraphPlug.m_FF3DAF1E")
                .and_then(serde_json::Value::as_array)
                .and_then(|list| list.first())
                .and_then(as_index)
                .filter(|&raw| {
                    screen
                        .state(usize::from(raw))
                        .is_some_and(|node| node.is_networked())
                })
                .and_then(|raw| owner_slot(screen, raw).ok());
            let (Ok(switch), Ok(stack)) = (
                owner_slot(screen, u16::try_from(raw).ok()?),
                owner_slot(screen, stack_raw),
            ) else {
                return None;
            };
            return Some(SelectLock {
                switch,
                stack,
                host,
            });
        }
    }
    None
}

fn layout(graph: &Graph) -> io::Result<Layout> {
    Layout::try_from(graph).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn owner_slot(graph: &Graph, index: u16) -> io::Result<StateSlot> {
    let wire = graph.owner_slot(usize::from(index)).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "controller graph {:04X} lacks owner state {index}",
                graph.index
            ),
        )
    })?;
    Ok(StateSlot { index, wire })
}

fn presence_bit(graph: &Graph, id: u32) -> io::Result<usize> {
    graph.presence_bit(id).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "controller graph {:04X} lacks presence variable {id}",
                graph.index
            ),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_content::PRACTICE_RANGE_MODE;
    const TEAM_ENTRY: u32 = 0x288d;
    use std::path::PathBuf;

    const SOLDIER: u64 = 0x02e0_0000_0000_006e;
    const REAPER: u64 = 0x02e0_0000_0000_0002;

    fn assert_frame(frame: &BitWriter, bits: usize, hex: &str) {
        assert_eq!(frame.bit_len(), bits);
        let actual: String = frame
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(actual, hex);
    }

    #[test]
    fn team_entry_exact_wire_bytes_with_and_without_pick() {
        let layout = Layout {
            graph: TEAM_ENTRY as u16,
            owner_slots: 0,
            remote_slots: 0,
            presence_slots: 0,
        };
        let selected = team_entry(layout, Some(SOLDIER)).unwrap();
        assert_frame(&selected, 167, "88461400631dc8e002dc248400953693c105b80100");
        let choosing = team_entry(layout, None).unwrap();
        assert_frame(&choosing, 69, "884614001342000000");
        assert_eq!(team_entry(layout, Some(0)).unwrap(), choosing);
    }

    #[test]
    fn picker_variable_deltas_match_python_without_remounting_the_screen() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../fixtures/behavior/hero-picker-variables-v1.json"
        ))
        .unwrap();
        let number = |key: &str| fixture[key].as_u64().unwrap();
        let controller = Controller {
            screen_sync: number("screen_sync_slots") as usize,
            screen_states: number("screen_state_slots") as usize,
            assembling_sync: number("assembling_sync_slot") as usize,
            ..Controller::fixture_for_test()
        };
        let hero = orpheus_core::parse_guid(fixture["hero"].as_str().unwrap());
        for case in fixture["cases"].as_array().unwrap() {
            let frame = controller
                .selection_delta(
                    number("command_frame") as u32,
                    ControllerFrame {
                        select_open: case["open"].as_bool().unwrap(),
                        skins: case["assembling"].as_bool().unwrap(),
                        hide_assemble: true,
                        hero,
                        ..ControllerFrame::default()
                    },
                    case["update_assembling"].as_bool().unwrap(),
                )
                .unwrap();
            assert_frame(
                &frame,
                case["bits"].as_u64().unwrap() as usize,
                case["hex"].as_str().unwrap(),
            );
        }
    }

    #[test]
    #[ignore = "requires an authorized 104319 runtime in ORPHEUS_RUNTIME_DIR"]
    fn junkenstein_controller_matches_reference_parent_tree() {
        let runtime = PathBuf::from(std::env::var_os("ORPHEUS_RUNTIME_DIR").unwrap());
        let graphs = GraphStore::load(runtime.join("data/game_graphs_174.json.gz")).unwrap();
        for mode in [
            crate::game_content::JUNKENSTEIN_REVENGE,
            crate::game_content::JUNKENSTEIN_ENDLESS,
        ] {
            let controller = Controller::load(&graphs, mode).unwrap();
            let frame = controller
                .controller_frame(
                    200,
                    ControllerFrame {
                        select_open: true,
                        ..ControllerFrame::default()
                    },
                )
                .unwrap();
            assert_frame(
                &frame,
                543,
                "822c441940403250000042118504dc118b283400806844a10101c00c13a096f5200000090000003000004200080000000000000000000000001a00c0221518000000001b",
            );
        }
    }

    #[test]
    #[ignore = "requires an authorized 104319 runtime in ORPHEUS_RUNTIME_DIR"]
    fn practice_and_pvp_controller_frames_match_reference_graphs_and_bytes() {
        let runtime = PathBuf::from(
            std::env::var_os("ORPHEUS_RUNTIME_DIR").expect("set ORPHEUS_RUNTIME_DIR"),
        );
        let graphs =
            GraphStore::load(runtime.join("data").join("game_graphs_174.json.gz")).unwrap();
        let practice = Controller::load(&graphs, PRACTICE_RANGE_MODE).unwrap();
        let pvp = Controller::load(&graphs, 0).unwrap();
        let open = ControllerFrame {
            select_open: true,
            skins: true,
            ..ControllerFrame::default()
        };
        let extra = BTreeMap::from([(19, Value::Bool(false)), (0, Value::Bool(true))]);
        for (controller, command_frame, input, bits, expected) in [
            (
                practice,
                123456,
                open,
                446,
                "1a483c0040044f805044a1002bc4220a090020c84128800ad188420202801926402deb410040080000002000910458a3028700000000d80d",
            ),
            (
                practice,
                123456,
                ControllerFrame {
                    hide_assemble: true,
                    hero: Some(SOLDIER),
                    ..open
                },
                528,
                "1a483c0040044f805044a1002bc4220a090020c84128800ad188420202801926402deb41b10e6470016e00801000000040002209b046050e61572110000000006037",
            ),
            (
                practice,
                123457,
                ControllerFrame {
                    hero: Some(REAPER),
                    ..ControllerFrame::default()
                },
                489,
                "3a483c0040044f805044a1002bc4220a090020c84128800ad188420202801926002deb01b10e6470010200801000000040002209b0460506000000c06e00",
            ),
            (
                pvp,
                123456,
                open,
                485,
                "1a483c00404032805044a10077c4220a0900201a5148400030c304a8653d080000004200080000000000000000000000001200c01a113804000000c006",
            ),
            (
                pvp,
                123458,
                ControllerFrame {
                    presence: Some(&extra),
                    hero: Some(SOLDIER),
                    ..ControllerFrame::default()
                },
                534,
                "5a483c00404032805044a10077c4220a0900201a5148400030c304a0653d20d6810c2ec00d801000000100040000000000000000000000000900608d080c000000800d",
            ),
        ] {
            let frame = controller.controller_frame(command_frame, input).unwrap();
            assert_frame(&frame, bits, expected);
        }
        assert_frame(
            &practice.team_entry_frame(Some(SOLDIER)).unwrap(),
            167,
            "88461400631dc8e002dc248400953693c105b80100",
        );
        assert_eq!(
            pvp.controller_frame(0, open),
            Err(WireError::ZeroCommandFrame)
        );
    }
}
