//! Map-agnostic A* pathfinding over derived `0x12` tactical navigation volumes
//! (`STUAITacticalVolumes` / `data/navigation/<XXXX>.json.gz`).
//!
//! Shared by all PvP AI heroes, Practice Range bots, and PvE units so every
//! retail 104319 map has native obstacle-aware pathfinding without map-specific
//! hardcoded waypoint tables.

use std::{
    cmp::Ordering,
    collections::{BinaryHeap, HashMap},
    io,
    path::Path,
};

use crate::nav_chunks::{AiCellsBlob, MapNavigation, load_ai_cells, load_map_navigation};

#[derive(Clone, Debug)]
struct NavNode {
    anchor: [f64; 3],
    walkable: bool,
    neighbours: Vec<usize>,
}

/// Runtime navigation graph built from a map's `0x12` tactical volume data
/// (and optional `ORPHAIC1` AI cell index).
#[derive(Clone, Debug)]
pub struct NavigationWorld {
    pub map: String,
    nodes: Vec<NavNode>,
    pub ai_cells: Option<AiCellsBlob>,
}

#[derive(Clone, Copy)]
struct OpenEntry {
    index: usize,
    f_score: f64,
}

impl PartialEq for OpenEntry {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index && self.f_score.to_bits() == other.f_score.to_bits()
    }
}
impl Eq for OpenEntry {}

impl Ord for OpenEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // Min-heap by f_score, deterministic tie-break by node index.
        other
            .f_score
            .total_cmp(&self.f_score)
            .then_with(|| other.index.cmp(&self.index))
    }
}

impl PartialOrd for OpenEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn dist_sq3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

impl NavigationWorld {
    /// Build a `NavigationWorld` from an already-parsed `MapNavigation`.
    pub fn from_map_navigation(nav: MapNavigation, ai_cells: Option<AiCellsBlob>) -> Self {
        let count = nav.volumes.len();
        let mut nodes: Vec<NavNode> = nav
            .volumes
            .iter()
            .map(|vol| NavNode {
                anchor: vol.anchor(),
                walkable: vol.has_walkable_cells(),
                neighbours: vol
                    .neighbours
                    .iter()
                    .filter_map(|&n| {
                        let idx = n as usize;
                        (idx < count).then_some(idx)
                    })
                    .collect(),
            })
            .collect();
        // Ensure undirected traversability for any asymmetric neighbour edge while keeping determinism.
        let mut reverse_edges: Vec<(usize, usize)> = Vec::new();
        for (i, node) in nodes.iter().enumerate() {
            for &j in &node.neighbours {
                if !nodes[j].neighbours.contains(&i) {
                    reverse_edges.push((j, i));
                }
            }
        }
        for (j, i) in reverse_edges {
            nodes[j].neighbours.push(i);
        }
        for node in &mut nodes {
            node.neighbours.sort_unstable();
            node.neighbours.dedup();
        }
        Self {
            map: nav.map,
            nodes,
            ai_cells,
        }
    }

    /// Load a map's `0x12` navigation volumes and optional `ORPHAIC1` AI cells from a runtime pack.
    pub fn load_for_map(runtime_dir: &Path, map_hex: &str) -> io::Result<Self> {
        let nav = load_map_navigation(runtime_dir, map_hex)?;
        let cells = load_ai_cells(runtime_dir, map_hex).ok();
        Ok(Self::from_map_navigation(nav, cells))
    }

    pub fn volume_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn walkable_volume_count(&self) -> usize {
        self.nodes.iter().filter(|n| n.walkable).count()
    }

    pub fn volume_anchor(&self, index: usize) -> Option<[f64; 3]> {
        self.nodes.get(index).map(|n| n.anchor)
    }

    /// Find the nearest walkable tactical volume index and its world anchor.
    pub fn nearest_walkable(&self, point: [f64; 3]) -> Option<(usize, [f64; 3])> {
        let mut best: Option<(usize, f64)> = None;
        for (idx, node) in self.nodes.iter().enumerate() {
            if !node.walkable {
                continue;
            }
            let d2 = dist_sq3(point, node.anchor);
            if best.is_none_or(|(_, best_d2)| d2 < best_d2) {
                best = Some((idx, d2));
            }
        }
        best.map(|(idx, _)| (idx, self.nodes[idx].anchor))
    }

    /// Compute a deterministic A* path between two world positions over the `0x12`
    /// tactical volume connectivity graph.
    pub fn find_path(&self, start: [f64; 3], goal: [f64; 3]) -> Option<Vec<[f64; 3]>> {
        let (start_idx, _) = self.nearest_walkable(start)?;
        let (goal_idx, _) = self.nearest_walkable(goal)?;
        if start_idx == goal_idx {
            return Some(vec![self.nodes[start_idx].anchor, goal]);
        }
        let goal_anchor = self.nodes[goal_idx].anchor;

        let mut open = BinaryHeap::new();
        let mut came_from: HashMap<usize, usize> = HashMap::new();
        let mut g_score: HashMap<usize, f64> = HashMap::new();

        g_score.insert(start_idx, 0.0);
        open.push(OpenEntry {
            index: start_idx,
            f_score: dist3(self.nodes[start_idx].anchor, goal_anchor),
        });

        while let Some(current) = open.pop() {
            if current.index == goal_idx {
                let mut indices = vec![goal_idx];
                let mut cursor = goal_idx;
                while let Some(&prev) = came_from.get(&cursor) {
                    indices.push(prev);
                    cursor = prev;
                }
                indices.reverse();
                let mut waypoints: Vec<[f64; 3]> =
                    indices.into_iter().map(|i| self.nodes[i].anchor).collect();
                if waypoints
                    .last()
                    .is_none_or(|&last| dist3(last, goal) > 0.25)
                {
                    waypoints.push(goal);
                }
                return Some(waypoints);
            }
            let current_g = g_score
                .get(&current.index)
                .copied()
                .unwrap_or(f64::INFINITY);
            let current_anchor = self.nodes[current.index].anchor;
            for &next in &self.nodes[current.index].neighbours {
                if !self.nodes[next].walkable {
                    continue;
                }
                let step = dist3(current_anchor, self.nodes[next].anchor).max(0.01);
                let tentative_g = current_g + step;
                if tentative_g < g_score.get(&next).copied().unwrap_or(f64::INFINITY) {
                    came_from.insert(next, current.index);
                    g_score.insert(next, tentative_g);
                    let f = tentative_g + dist3(self.nodes[next].anchor, goal_anchor);
                    open.push(OpenEntry {
                        index: next,
                        f_score: f,
                    });
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nav_chunks::TacticalVolume;

    fn vol(x: f64, z: f64, neighbours: &[u32]) -> TacticalVolume {
        TacticalVolume {
            floor: [x, 0.0, z],
            origin: [0, 0, 0],
            size: [2, 1, 2],
            neighbours: neighbours.to_vec(),
            walkable: vec![0xF],
            bounds: None,
            flags: 0,
        }
    }

    #[test]
    fn astar_finds_shortest_detour_around_unlinked_obstacle() {
        // 0 -- 1 -- 2 -- 4 (detour)
        // 0 -- 3 (dead end)
        let nav = MapNavigation {
            map: "test".into(),
            chunk: "0x0BC0001200000000".into(),
            volumes: vec![
                vol(0.0, 0.0, &[1, 3]),
                vol(0.0, 10.0, &[0, 2]),
                vol(10.0, 10.0, &[1, 4]),
                vol(5.0, 0.0, &[0]),
                vol(10.0, 0.0, &[2]),
            ],
        };
        let world = NavigationWorld::from_map_navigation(nav, None);
        let path = world.find_path([0.2, 0.0, 0.1], [10.0, 0.0, 0.0]).unwrap();
        assert!(path.len() >= 4);
        assert_eq!(path[0], [0.0, 0.0, 0.0]);
        assert_eq!(path[1], [0.0, 0.0, 10.0]);
        assert_eq!(path[2], [10.0, 0.0, 10.0]);
        assert_eq!(path[3], [10.0, 0.0, 0.0]);
    }

    #[test]
    #[ignore = "requires separately prepared 104319 runtime"]
    fn retail_104319_navigation_finds_paths_across_pvp_and_pve_maps() {
        let runtime = std::path::PathBuf::from(std::env::var_os("ORPHEUS_RUNTIME_DIR").unwrap());
        // Practice Range (0688), Adlersbrunn/Junkenstein (06C9), King's Row (00D4), Temple of Anubis (005B).
        for map_hex in ["0688", "06C9", "00D4", "005B"] {
            let world = NavigationWorld::load_for_map(&runtime, map_hex)
                .unwrap_or_else(|e| panic!("failed to load 0x12 nav for {map_hex}: {e}"));
            assert!(
                world.walkable_volume_count() > 10,
                "{map_hex} should have >10 walkable 0x12 volumes"
            );
            let cells = world
                .ai_cells
                .as_ref()
                .unwrap_or_else(|| panic!("{map_hex} should load ORPHAIC1 ai cells"));
            assert!(
                cells.cell_count > 0,
                "{map_hex} ORPHAIC1 should contain AI cells"
            );
            // Pick a connected pair of volumes separated by at least 2 hops.
            let mut found = false;
            'search: for i in 0..world.volume_count() {
                if !world.nodes[i].walkable || world.nodes[i].neighbours.is_empty() {
                    continue;
                }
                for &mid in &world.nodes[i].neighbours {
                    for &far in &world.nodes[mid].neighbours {
                        if far != i
                            && !world.nodes[i].neighbours.contains(&far)
                            && world.nodes[far].walkable
                        {
                            let start = world.volume_anchor(i).unwrap();
                            let goal = world.volume_anchor(far).unwrap();
                            let path = world.find_path(start, goal).unwrap_or_else(|| {
                                panic!("{map_hex}: expected A* path from vol {i} to {far}")
                            });
                            assert!(
                                path.len() >= 3,
                                "{map_hex}: expected multi-hop path, got {} points",
                                path.len()
                            );
                            found = true;
                            break 'search;
                        }
                    }
                }
            }
            assert!(found, "{map_hex}: no 2-hop connected volume pair found");
        }
    }
}
