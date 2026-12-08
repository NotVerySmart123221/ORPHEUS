//! Pure-Rust Overwatch 1.74.0.0.104319 runtime asset derivations and cache manager.
//!
//! Each derivation reads assets directly through [`Install`] (`orpheus-casc` +
//! `orpheus-stu` + PE `.rdata`) and emits runtime pack files in ORPHEUS's exact
//! pack layout. [`diff`] compares derived outputs against an existing prepared
//! runtime pack oracle (JSON by value, binary by exact bytes).

#![forbid(unsafe_code)]

pub mod arcade_cards;
pub mod cache;
pub mod client;
pub mod codecs;
pub mod collision;
pub mod enriched;
pub mod game_params;
pub mod graphs;
pub mod guid_names;
pub mod heroes;
mod install;
pub mod junkenstein;
pub mod lists;
pub mod lobby_templates;
pub mod maps;
pub mod model;
pub mod movers;
pub mod navigation;
pub mod npc_profiles;
mod possession;
pub mod progress;
pub mod prop_shapes;
pub mod pve_voice;
pub mod queues;
pub mod raycast_receivers;
pub mod resource_keys;
pub mod spawners;
pub mod status_scripts;
pub mod voice;

use std::{
    collections::BTreeMap,
    fmt, fs, io,
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

pub use install::{
    Install, detect_preferred_locales, guid_from_parts, guid_hex, guid_name, guid_type,
    install_root, locate_client_program,
};
pub use progress::{
    NoopProgress, ProgressEvent, ProgressSink, RenderMode, StageProgress, TerminalProgress,
};

/// Scoped context passed to derivations that report fine-grained sub-item progress.
#[derive(Clone, Copy)]
pub struct ProgressCtx<'a> {
    pub step_index: usize,
    pub total_steps: usize,
    pub step_name: &'static str,
    pub sink: &'a dyn ProgressSink,
}

impl<'a> ProgressCtx<'a> {
    pub fn report(&self, sub_done: usize, sub_total: usize, detail: impl Into<String>) {
        self.sink.on_progress(ProgressEvent {
            step_index: self.step_index,
            total_steps: self.total_steps,
            step_name: self.step_name,
            sub_done,
            sub_total,
            detail: detail.into(),
        });
    }
}

/// One derived file: its relative path inside the runtime pack and its bytes.
pub struct Output {
    pub path: String,
    pub bytes: Vec<u8>,
}

impl Output {
    pub fn json(path: impl Into<String>, value: &serde_json::Value) -> Self {
        let mut bytes = serde_json::to_vec_pretty(value).expect("JSON values serialize");
        bytes.push(b'\n');
        Self {
            path: path.into(),
            bytes,
        }
    }

    pub fn json_typed<T: serde::Serialize>(path: impl Into<String>, value: &T) -> Self {
        let mut bytes = serde_json::to_vec_pretty(value).expect("typed JSON values serialize");
        bytes.push(b'\n');
        Self {
            path: path.into(),
            bytes,
        }
    }

    pub fn json_compact<T: serde::Serialize>(path: impl Into<String>, value: &T) -> Self {
        let bytes = serde_json::to_vec(value).expect("typed JSON values serialize");
        Self {
            path: path.into(),
            bytes,
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Asset(String),
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Asset(reason) => f.write_str(reason),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

pub(crate) fn asset_error(reason: impl Into<String>) -> Error {
    Error::Asset(reason.into())
}

/// One step in the dependency-ordered derivation pipeline.
pub struct Derivation {
    pub name: &'static str,
    pub derive: fn(&Install, &Path) -> Result<Vec<Output>>,
}

/// Registered derivations in dependency order.
pub const DERIVATIONS: &[Derivation] = &[
    Derivation {
        name: "client",
        derive: client::derive,
    },
    Derivation {
        name: "resource_keys",
        derive: resource_keys::derive,
    },
    Derivation {
        name: "status_scripts",
        derive: status_scripts::derive,
    },
    Derivation {
        name: "lists",
        derive: lists::derive,
    },
    Derivation {
        name: "arcade_cards",
        derive: arcade_cards::derive,
    },
    Derivation {
        name: "heroes",
        derive: heroes::derive,
    },
    Derivation {
        name: "voice",
        derive: voice::derive,
    },
    Derivation {
        name: "lobby_templates",
        derive: lobby_templates::derive,
    },
    Derivation {
        name: "maps",
        derive: maps::derive,
    },
    Derivation {
        name: "collision",
        derive: collision::derive,
    },
    Derivation {
        name: "navigation",
        derive: navigation::derive,
    },
    Derivation {
        name: "spawners",
        derive: spawners::derive,
    },
    Derivation {
        name: "queues",
        derive: queues::derive,
    },
    Derivation {
        name: "junkenstein",
        derive: junkenstein::derive,
    },
    Derivation {
        name: "pve_voice",
        derive: pve_voice::derive,
    },
    Derivation {
        name: "npc_profiles",
        derive: npc_profiles::derive,
    },
    Derivation {
        name: "graphs",
        derive: graphs::derive,
    },
    Derivation {
        name: "movers",
        derive: movers::derive,
    },
    Derivation {
        name: "enriched",
        derive: enriched::derive,
    },
    Derivation {
        name: "codecs",
        derive: codecs::derive,
    },
    Derivation {
        name: "game_params",
        derive: game_params::derive,
    },
];

pub const OUTPUTS: &str = "outputs.txt";
pub const MANIFEST: &str = "manifest.json";
const MANIFEST_SCHEMA: &str = "orpheus-runtime-copy-v1";

/// Run every registered derivation, write its outputs under `out`, and emit
/// `manifest.json` (`orpheus-runtime-copy-v1`) covering every written payload.
pub fn build(install: &Install, out: &Path) -> Result<Vec<PathBuf>> {
    build_with_progress(install, out, &NoopProgress)
}

/// Run every registered derivation with live progress reporting to `sink`,
/// write outputs under `out`, and emit `manifest.json`.
pub fn build_with_progress(
    install: &Install,
    out: &Path,
    sink: &dyn ProgressSink,
) -> Result<Vec<PathBuf>> {
    let names: Vec<&str> = DERIVATIONS.iter().map(|d| d.name).collect();
    let total_steps = names.len() + 1;
    let written = build_selected_with_progress(install, out, &names, total_steps, sink)?;
    write_manifest_with_progress(out, &written, total_steps, total_steps, sink)?;
    Ok(written)
}

fn write_manifest_with_progress(
    out: &Path,
    written: &[PathBuf],
    step_index: usize,
    total_steps: usize,
    sink: &dyn ProgressSink,
) -> Result<()> {
    let ctx = ProgressCtx {
        step_index,
        total_steps,
        step_name: "manifest",
        sink,
    };
    let total = written.len().max(1);
    ctx.report(0, total, MANIFEST);
    let mut hashes: BTreeMap<String, String> = BTreeMap::new();
    for (idx, path) in written.iter().enumerate() {
        let rel = path
            .strip_prefix(out)
            .map_err(|_| asset_error(format!("output escapes pack root: {}", path.display())))?;
        let key = rel.to_string_lossy().replace('\\', "/");
        let bytes = fs::read(path)?;
        hashes.insert(key, format!("{:x}", Sha256::digest(&bytes)));
        ctx.report(idx + 1, total, MANIFEST);
    }
    let manifest = serde_json::json!({
        "schema": MANIFEST_SCHEMA,
        "sha256": hashes,
    });
    let mut bytes = serde_json::to_vec_pretty(&manifest).expect("manifest JSON serializes");
    bytes.push(b'\n');
    fs::write(out.join(MANIFEST), bytes)?;
    Ok(())
}

/// Run only the named derivations in dependency order and write their outputs under `out`.
pub fn build_selected(install: &Install, out: &Path, names: &[&str]) -> Result<Vec<PathBuf>> {
    build_selected_with_progress(install, out, names, names.len().max(1), &NoopProgress)
}

fn build_selected_with_progress(
    install: &Install,
    out: &Path,
    names: &[&str],
    total_steps: usize,
    sink: &dyn ProgressSink,
) -> Result<Vec<PathBuf>> {
    for &requested in names {
        if !DERIVATIONS.iter().any(|d| d.name == requested) {
            return Err(asset_error(format!("unknown derivation {requested:?}")));
        }
    }
    let mut written = Vec::new();
    let mut list = String::new();
    let mut step_index = 0usize;
    for derivation in DERIVATIONS {
        if !names.contains(&derivation.name) {
            continue;
        }
        step_index += 1;
        let ctx = ProgressCtx {
            step_index,
            total_steps,
            step_name: derivation.name,
            sink,
        };
        let outputs = match derivation.name {
            "heroes" => heroes::derive_with_progress(install, out, ctx)?,
            "enriched" => enriched::derive_with_progress(install, out, ctx)?,
            "collision" => collision::derive_with_progress(install, out, ctx)?,
            "navigation" => navigation::derive_with_progress(install, out, ctx)?,
            "graphs" => graphs::derive_with_progress(install, out, ctx)?,
            _ => {
                ctx.report(0, 1, "");
                let out_vec = (derivation.derive)(install, out)?;
                ctx.report(1, 1, "");
                out_vec
            }
        };
        for output in outputs {
            let path = write_output(out, &output)?;
            written.push(path);
            list.push_str(&format!("{}\t{}\n", derivation.name, output.path));
        }
    }
    fs::create_dir_all(out)?;
    fs::write(out.join(OUTPUTS), list)?;
    Ok(written)
}

pub fn write_output(out: &Path, output: &Output) -> Result<PathBuf> {
    let path = out.join(&output.path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, &output.bytes)?;
    Ok(path)
}

#[derive(Debug, PartialEq)]
pub enum Difference {
    Same,
    Missing,
    Differs(String),
}

/// Compare a derived output with the oracle file in `pack`: JSON/gzip-JSON by
/// value, everything else by exact bytes.
pub fn diff(output: &Output, pack: &Path) -> Result<Difference> {
    let oracle = match fs::read(pack.join(&output.path)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Difference::Missing),
        Err(error) => return Err(error.into()),
    };
    let decode = |bytes: &[u8]| -> Result<Option<serde_json::Value>> {
        let text = if output.path.ends_with(".json.gz") {
            let mut text = Vec::new();
            io::Read::read_to_end(&mut flate2::read::GzDecoder::new(bytes), &mut text)?;
            text
        } else if output.path.ends_with(".json") {
            bytes.to_vec()
        } else {
            return Ok(None);
        };
        serde_json::from_slice(&text)
            .map(Some)
            .map_err(|error| asset_error(format!("{}: {error}", output.path)))
    };
    Ok(match (decode(&output.bytes)?, decode(&oracle)?) {
        (Some(derived), Some(oracle)) => match first_difference(&derived, &oracle, "") {
            None => Difference::Same,
            Some(path) => Difference::Differs(path),
        },
        _ if output.bytes == oracle => Difference::Same,
        _ => Difference::Differs("bytes".into()),
    })
}

/// The first JSON path where two values differ.
pub fn first_difference(a: &serde_json::Value, b: &serde_json::Value, at: &str) -> Option<String> {
    use serde_json::Value::{Array, Object};
    match (a, b) {
        (Object(a), Object(b)) => {
            for (key, value) in a {
                let path = format!("{at}.{key}");
                match b.get(key) {
                    None => return Some(format!("{path} (only derived)")),
                    Some(other) => {
                        if let Some(found) = first_difference(value, other, &path) {
                            return Some(found);
                        }
                    }
                }
            }
            b.keys()
                .find(|key| !a.contains_key(*key))
                .map(|key| format!("{at}.{key} (only in the pack)"))
        }
        (Array(a), Array(b)) => {
            if a.len() != b.len() {
                return Some(format!("{at} (length {} vs {})", a.len(), b.len()));
            }
            a.iter()
                .zip(b)
                .enumerate()
                .find_map(|(index, (a, b))| first_difference(a, b, &format!("{at}[{index}]")))
        }
        _ if numbers_equal(a, b) || a == b => None,
        _ => Some(format!("{at} ({a} vs {b})")),
    }
}

fn numbers_equal(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn diff_compares_json_by_value_and_binary_by_bytes() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("data")).unwrap();
        fs::write(
            dir.path().join("data/sample.json"),
            r#"{"a":1.0,"b":[2,3]}"#,
        )
        .unwrap();
        let same = Output::json("data/sample.json", &json!({"b": [2, 3], "a": 1}));
        assert_eq!(diff(&same, dir.path()).unwrap(), Difference::Same);

        let changed = Output::json("data/sample.json", &json!({"a": 2, "b": [2, 3]}));
        assert!(matches!(
            diff(&changed, dir.path()).unwrap(),
            Difference::Differs(path) if path.starts_with(".a ")
        ));

        fs::write(dir.path().join("data/key.bin"), [1u8, 2, 3]).unwrap();
        let bin_same = Output {
            path: "data/key.bin".into(),
            bytes: vec![1, 2, 3],
        };
        let bin_diff = Output {
            path: "data/key.bin".into(),
            bytes: vec![1, 2, 4],
        };
        assert_eq!(diff(&bin_same, dir.path()).unwrap(), Difference::Same);
        assert_eq!(
            diff(&bin_diff, dir.path()).unwrap(),
            Difference::Differs("bytes".into())
        );
    }
}
