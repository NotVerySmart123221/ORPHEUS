//! Automated architectural & industrial code-quality guardrails.
//!
//! Enforces fourteen repository-wide invariants on every test run:
//! 1. Every non-test `.rs` source file under `rust/` stays strictly below 1,500 physical lines.
//! 2. Zero mechanical `*_partN.rs` / `partN.rs` files remain anywhere under `rust/`.
//! 3. Zero `.unwrap()` calls appear in production (non-`#[cfg(test)]`) non-test `.rs` code.
//! 4. Strict Cargo workspace DAG & `orpheus-sim` extraction boundaries hold.
//! 5. `unsafe` code is quarantined to `orpheus-launcher` and `orpheus-relay`, with `#![forbid(unsafe_code)]` on all other subcrates.
//! 6. Relative Markdown links across top-level docs and `docs/**/*.md` resolve to existing files.
//! 7. Zero hardcoded graph-ID, `(site.graph, site.node)`, or runtime hero-GUID branch guards remain in `statescript`, `sim`, or root `rust/src`.
//! 8. Exactly two production `impl World` hosts exist across the entire workspace (`EmptyWorld` and `RoomScriptWorld`).
//! 9. Zero legacy world host files, names, or actor-flavor enum wrappers exist anywhere under `rust/`.
//! 10. `RoomSimulation` holds strictly 1 field (`world: World`) with all gameplay entities derived as `bevy_ecs::Component`.
//! 11. Zero static `hero_ability_rules` tables or hero-specific combat bypass helpers remain.
//! 12. Zero placement tuples, hardcoded graph-ID lookups, or PvP HUD `0x0580...` graph GUID literals remain.
//! 13. Zero decimal graph IDs or specific `0x02e0...` hero GUID literals appear in runtime code, and inline `#[cfg(test)]` items cannot hide subsequent production code.
//! 14. Zero legacy non-Rust scripts or retired `scripts/` / `relay/` directories remain anywhere in the repository.

use std::{
    fs,
    path::{Path, PathBuf},
};

const MAX_NON_TEST_LINES: usize = 1_500;

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn is_test_source(path: &Path, content: &str) -> bool {
    let normalized = path.to_string_lossy().replace('\\', "/");
    if normalized.contains("/tests/") || normalized.contains("/benches/") {
        return true;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name == "tests.rs" || name.ends_with("_tests.rs") || name.ends_with("_test.rs") {
        return true;
    }
    content
        .lines()
        .take(8)
        .any(|line| line.trim() == "#![cfg(test)]")
}

fn collect_files_with_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path
                .file_name()
                .is_some_and(|n| n == "target" || n == ".git")
            {
                continue;
            }
            collect_files_with_ext(&path, ext, out);
        } else if path.extension().is_some_and(|e| e == ext) {
            out.push(path);
        }
    }
}

fn is_cfg_test_attr(trimmed: &str) -> bool {
    trimmed.starts_with("#[cfg(test)]")
        || trimmed.starts_with("#[cfg(any(test,")
        || trimmed.starts_with("#[cfg(all(test,")
}

fn strip_line_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_string = false;
    let mut escaped = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            return &line[..i];
        }
        i += 1;
    }
    line
}

/// Tracks multi-line strings, raw strings (`r#"..."#`), and block comments
/// while scanning delimiter balance for a `#[cfg(test)]`-gated item.
#[derive(Default)]
struct DelimiterScanner {
    brace_depth: i32,
    paren_depth: i32,
    bracket_depth: i32,
    saw_brace: bool,
    in_string: bool,
    raw_string_hashes: Option<usize>,
    block_comment_depth: usize,
}

impl DelimiterScanner {
    fn scan_line(&mut self, line: &str) -> bool {
        let bytes = line.as_bytes();
        let mut i = 0;
        let mut finished = false;
        while i < bytes.len() {
            if let Some(hashes) = self.raw_string_hashes {
                if bytes[i] == b'"' {
                    let mut matched = 0;
                    while matched < hashes
                        && i + 1 + matched < bytes.len()
                        && bytes[i + 1 + matched] == b'#'
                    {
                        matched += 1;
                    }
                    if matched == hashes {
                        self.raw_string_hashes = None;
                        i += 1 + hashes;
                        continue;
                    }
                }
                i += 1;
                continue;
            }
            if self.in_string {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    self.in_string = false;
                }
                i += 1;
                continue;
            }
            if self.block_comment_depth > 0 {
                if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    self.block_comment_depth += 1;
                    i += 2;
                    continue;
                }
                if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    self.block_comment_depth -= 1;
                    i += 2;
                    continue;
                }
                i += 1;
                continue;
            }
            if bytes[i] == b'/' && i + 1 < bytes.len() {
                if bytes[i + 1] == b'/' {
                    break;
                }
                if bytes[i + 1] == b'*' {
                    self.block_comment_depth += 1;
                    i += 2;
                    continue;
                }
            }
            // Check raw string literal: `r"..."`, `r#"..."#`, `br"..."`, `br#"..."#`
            let raw_start = if bytes[i] == b'r' {
                Some(i + 1)
            } else if bytes[i] == b'b' && i + 1 < bytes.len() && bytes[i + 1] == b'r' {
                Some(i + 2)
            } else {
                None
            };
            if let Some(mut j) = raw_start {
                let prev_ok =
                    i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
                if prev_ok {
                    let mut hashes = 0usize;
                    while j < bytes.len() && bytes[j] == b'#' {
                        hashes += 1;
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b'"' {
                        self.raw_string_hashes = Some(hashes);
                        i = j + 1;
                        continue;
                    }
                }
            }
            match bytes[i] {
                b'"' => self.in_string = true,
                b'\'' => {
                    if i + 2 < bytes.len() && bytes[i + 1] != b'\\' && bytes[i + 2] == b'\'' {
                        i += 3;
                        continue;
                    }
                    if i + 3 < bytes.len() && bytes[i + 1] == b'\\' && bytes[i + 3] == b'\'' {
                        i += 4;
                        continue;
                    }
                }
                b'{' => {
                    self.brace_depth += 1;
                    self.saw_brace = true;
                }
                b'}' => {
                    self.brace_depth -= 1;
                    if self.saw_brace
                        && self.brace_depth <= 0
                        && self.paren_depth <= 0
                        && self.bracket_depth <= 0
                    {
                        finished = true;
                    }
                }
                b'(' => self.paren_depth += 1,
                b')' => self.paren_depth -= 1,
                b'[' => self.bracket_depth += 1,
                b']' => self.bracket_depth -= 1,
                b';' | b','
                    if !self.saw_brace
                        && self.brace_depth == 0
                        && self.paren_depth == 0
                        && self.bracket_depth == 0 =>
                {
                    finished = true;
                }
                _ => {}
            }
            i += 1;
        }
        finished
    }
}

/// Returns `(1-based line number, trimmed line, code without line comment)` for
/// every non-comment production line in `content`, skipping only the item or
/// block directly gated by `#[cfg(test)]` / `#[cfg(any(test, ...))]` rather
/// than prematurely truncating the rest of the file.
fn production_code_lines(content: &str) -> Vec<(usize, String, String)> {
    enum SkipState {
        None,
        AwaitingItem,
        InItem(DelimiterScanner),
    }

    let mut out = Vec::new();
    let mut state = SkipState::None;

    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        let code = strip_line_comment(line);
        let code_trimmed = code.trim();

        match &mut state {
            SkipState::None => {
                if is_cfg_test_attr(trimmed) {
                    if let Some(after_attr) = trimmed.find(']').map(|p| trimmed[p + 1..].trim()) {
                        if !after_attr.is_empty() && !after_attr.starts_with("//") {
                            let mut scanner = DelimiterScanner::default();
                            if !scanner.scan_line(after_attr) {
                                state = SkipState::InItem(scanner);
                            }
                            continue;
                        }
                    }
                    state = SkipState::AwaitingItem;
                    continue;
                }
                if trimmed.starts_with("//") || code_trimmed.is_empty() {
                    continue;
                }
                out.push((idx + 1, trimmed.to_owned(), code.to_owned()));
            }
            SkipState::AwaitingItem => {
                if code_trimmed.is_empty() || code_trimmed.starts_with("#[") {
                    continue;
                }
                let mut scanner = DelimiterScanner::default();
                state = if scanner.scan_line(line) {
                    SkipState::None
                } else {
                    SkipState::InItem(scanner)
                };
            }
            SkipState::InItem(scanner) => {
                if scanner.scan_line(line) {
                    state = SkipState::None;
                }
            }
        }
    }
    out
}

fn is_mechanical_part_name(file_name: &str) -> bool {
    let Some(stem) = file_name.strip_suffix(".rs") else {
        return false;
    };
    let Some(idx) = stem.rfind("part") else {
        return false;
    };
    let suffix = &stem[idx + 4..];
    !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit())
}

#[test]
fn non_test_rust_source_files_stay_under_1500_lines() {
    let rust_root = repo_root().join("rust");
    let mut files = Vec::new();
    collect_files_with_ext(&rust_root, "rs", &mut files);
    assert!(!files.is_empty(), "expected .rs files under rust/");

    let mut violations = Vec::new();
    for path in files {
        let content = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        if is_test_source(&path, &content) {
            continue;
        }
        let lines = content.lines().count();
        if lines >= MAX_NON_TEST_LINES {
            let rel = path.strip_prefix(&rust_root).unwrap_or(&path);
            violations.push(format!("{} ({lines} lines)", rel.display()));
        }
    }
    violations.sort();
    assert!(
        violations.is_empty(),
        "Non-test .rs files must be < {MAX_NON_TEST_LINES} physical lines:\n{}",
        violations.join("\n")
    );
}

#[test]
fn zero_mechanical_part_n_files_remain() {
    let rust_root = repo_root().join("rust");
    let mut files = Vec::new();
    collect_files_with_ext(&rust_root, "rs", &mut files);

    let mut violations = Vec::new();
    for path in files {
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if is_mechanical_part_name(name) {
                let rel = path.strip_prefix(repo_root()).unwrap_or(&path);
                violations.push(rel.display().to_string());
            }
        }
    }
    violations.sort();
    assert!(
        violations.is_empty(),
        "Mechanical *partN.rs files are forbidden:\n{}",
        violations.join("\n")
    );
}

#[test]
fn zero_production_unwrap_calls_before_cfg_test() {
    let rust_root = repo_root().join("rust");
    let mut files = Vec::new();
    collect_files_with_ext(&rust_root, "rs", &mut files);

    let mut violations = Vec::new();
    for path in files {
        let content = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        if is_test_source(&path, &content) {
            continue;
        }
        for (line_no, trimmed, code_part) in production_code_lines(&content) {
            if code_part.contains(".unwrap()") {
                let rel = path.strip_prefix(repo_root()).unwrap_or(&path);
                violations.push(format!("{}:{}: {}", rel.display(), line_no, trimmed));
            }
        }
    }
    violations.sort();
    assert!(
        violations.is_empty(),
        "Production .unwrap() calls are forbidden:\n{}",
        violations.join("\n")
    );
}

#[test]
fn strict_crate_dag_boundaries_hold() {
    let checks: &[(&str, &[&str])] = &[
        (
            "rust/crates/sim/Cargo.toml",
            &[
                "orpheus-lobby",
                "orpheus-bnet",
                "orpheus-casc",
                "orpheus-inspector",
                "orpheus-assets",
            ],
        ),
        (
            "rust/crates/lobby/Cargo.toml",
            &[
                "orpheus-sim",
                "orpheus-physics",
                "orpheus-statescript",
                "orpheus-inspector",
            ],
        ),
        (
            "rust/crates/inspector/Cargo.toml",
            &[
                "orpheus-lobby",
                "orpheus-bnet",
                "orpheus-casc",
                "orpheus-sim",
                "orpheus-statescript",
            ],
        ),
    ];

    for (manifest_rel, forbidden_list) in checks {
        let manifest_path = repo_root().join(manifest_rel);
        let manifest = fs::read_to_string(&manifest_path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", manifest_path.display()));
        for forbidden in *forbidden_list {
            assert!(
                !manifest.contains(forbidden),
                "{manifest_rel} must never depend on {forbidden}"
            );
        }
    }

    for sim_dir in [
        "game_combat",
        "script_player",
        "script_enemy",
        "game_replication",
        "room_script_world",
    ] {
        assert!(
            repo_root()
                .join("rust/crates/sim/src")
                .join(sim_dir)
                .is_dir(),
            "expected {sim_dir} to live inside rust/crates/sim/src/"
        );
        assert!(
            !repo_root().join("rust/src").join(sim_dir).exists(),
            "{sim_dir} must not remain in root rust/src/"
        );
    }
}

#[test]
fn unsafe_code_is_quarantined_to_launcher_and_relay() {
    let crates_dir = repo_root().join("rust/crates");
    let entries = fs::read_dir(&crates_dir)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", crates_dir.display()));

    let mut missing_forbid = Vec::new();
    for entry in entries.flatten() {
        let crate_dir = entry.path();
        if !crate_dir.is_dir() {
            continue;
        }
        let Some(name) = crate_dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if matches!(name, "launcher" | "relay") {
            continue;
        }
        let lib_rs = crate_dir.join("src/lib.rs");
        if lib_rs.exists() {
            let content = fs::read_to_string(&lib_rs)
                .unwrap_or_else(|err| panic!("failed to read {}: {err}", lib_rs.display()));
            if !content.contains("#![forbid(unsafe_code)]") {
                missing_forbid.push(format!("rust/crates/{name}/src/lib.rs"));
            }
        }
    }
    missing_forbid.sort();
    assert!(
        missing_forbid.is_empty(),
        "Subcrates outside launcher/relay must declare #![forbid(unsafe_code)]:\n{}",
        missing_forbid.join("\n")
    );

    let rust_root = repo_root().join("rust");
    let mut files = Vec::new();
    collect_files_with_ext(&rust_root, "rs", &mut files);
    let mut unsafe_hits = Vec::new();
    for path in files {
        let normalized = path.to_string_lossy().replace('\\', "/");
        if normalized.contains("/rust/crates/launcher/")
            || normalized.contains("/rust/crates/relay/")
        {
            continue;
        }
        let content = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        if is_test_source(&path, &content) {
            continue;
        }
        for (line_no, trimmed, code_part) in production_code_lines(&content) {
            if code_part.contains("unsafe {") || code_part.contains("unsafe fn ") {
                let rel = path.strip_prefix(repo_root()).unwrap_or(&path);
                unsafe_hits.push(format!("{}:{}: {}", rel.display(), line_no, trimmed));
            }
        }
    }
    unsafe_hits.sort();
    assert!(
        unsafe_hits.is_empty(),
        "Production unsafe code is forbidden outside launcher and relay:\n{}",
        unsafe_hits.join("\n")
    );
}

fn extract_markdown_links(line: &str) -> Vec<&str> {
    let mut links = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b']' && i + 1 < bytes.len() && bytes[i + 1] == b'(' {
            let start = i + 2;
            let mut depth = 1usize;
            let mut j = start;
            while j < bytes.len() && depth > 0 {
                match bytes[j] {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
                j += 1;
            }
            if depth == 0 && j > start {
                let raw = line[start..j - 1].trim();
                let target = raw.split_whitespace().next().unwrap_or("");
                if !target.is_empty() {
                    links.push(target);
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
    links
}

#[test]
fn markdown_relative_links_resolve_cleanly() {
    let root = repo_root();
    let mut md_files: Vec<PathBuf> = [
        "README.md",
        "README.zh-CN.md",
        "AGENTS.md",
        "CONTRIBUTING.md",
        "CHANGELOG.md",
        "data/README.md",
    ]
    .into_iter()
    .map(|rel| root.join(rel))
    .filter(|p| p.exists())
    .collect();
    collect_files_with_ext(&root.join("docs"), "md", &mut md_files);
    md_files.sort();

    let mut broken = Vec::new();
    for md_path in md_files {
        let content = fs::read_to_string(&md_path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", md_path.display()));
        let parent = md_path.parent().unwrap_or(root);
        let mut in_fence = false;
        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("```") {
                in_fence = !in_fence;
                continue;
            }
            if in_fence {
                continue;
            }
            for target in extract_markdown_links(line) {
                let clean = target.trim_matches(|c| c == '<' || c == '>');
                if clean.is_empty()
                    || clean.starts_with('#')
                    || clean.starts_with("http://")
                    || clean.starts_with("https://")
                    || clean.starts_with("mailto:")
                    || clean.starts_with("file://")
                {
                    continue;
                }
                let path_only = clean
                    .split('#')
                    .next()
                    .unwrap_or("")
                    .split('?')
                    .next()
                    .unwrap_or("");
                if path_only.is_empty() {
                    continue;
                }
                let resolved = parent.join(path_only);
                if !resolved.exists() {
                    let rel = md_path.strip_prefix(root).unwrap_or(&md_path);
                    broken.push(format!(
                        "{}:{}: broken link `{target}`",
                        rel.display(),
                        idx + 1
                    ));
                }
            }
        }
    }
    broken.sort();
    assert!(
        broken.is_empty(),
        "Broken relative Markdown links found:\n{}",
        broken.join("\n")
    );
}

#[test]
fn zero_hardcoded_graph_node_or_hero_guards() {
    let root = repo_root();
    let scan_roots = [
        root.join("rust/crates/statescript/src"),
        root.join("rust/crates/sim/src"),
        root.join("rust/src"),
    ];
    let mut files = Vec::new();
    for dir in &scan_roots {
        collect_files_with_ext(dir, "rs", &mut files);
    }
    assert!(!files.is_empty(), "expected runtime .rs files to scan");

    let forbidden_tokens = [
        "site.graph ==",
        "site.graph !=",
        "(site.graph, site.node)",
        "inst.graph == 0x",
        "inst.graph != 0x",
        ".index == 0x",
        ".index != 0x",
        "registration.permits(",
    ];
    let hero_guard_tokens = [
        "SUMMONER",
        "WITCH",
        "ROADHOG",
        "REAPER",
        "JUNKRAT",
        "ANA_BODY",
        "game_heroes::CASSIDY",
    ];

    let mut violations = Vec::new();
    for path in files {
        let content = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        if is_test_source(&path, &content) {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let allow_validation_cassidy = rel == "rust/crates/sim/src/pve_encounter/validation.rs";
        for (line_no, trimmed, code) in production_code_lines(&content) {
            for token in forbidden_tokens {
                if code.contains(token) {
                    violations.push(format!("{rel}:{line_no}: forbidden `{token}` -> {trimmed}"));
                }
            }
            for token in hero_guard_tokens {
                if allow_validation_cassidy && token == "game_heroes::CASSIDY" {
                    continue;
                }
                let matched = if token.contains("::") {
                    code.contains(token)
                } else {
                    code.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                        .any(|ident| ident == token)
                };
                if matched {
                    violations.push(format!(
                        "{rel}:{line_no}: forbidden runtime hero guard `{token}` -> {trimmed}"
                    ));
                }
            }
        }
    }
    violations.sort();
    assert!(
        violations.is_empty(),
        "Hardcoded graph/node/hero guards are forbidden in runtime code:\n{}",
        violations.join("\n")
    );
}

#[test]
fn single_production_statescript_world_host() {
    let root = repo_root();
    let mut files = Vec::new();
    collect_files_with_ext(&root.join("rust"), "rs", &mut files);

    let mut hosts = Vec::new();
    for path in files {
        let content = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        if is_test_source(&path, &content) {
            continue;
        }
        let mut prod = String::new();
        for (_, _, code) in production_code_lines(&content) {
            prod.push_str(&code);
            prod.push(' ');
        }
        let collapsed: String = prod.split_whitespace().collect::<Vec<_>>().join(" ");
        let has_world_impl = collapsed.contains("impl World for ")
            || collapsed.contains("impl<'") && collapsed.contains(" World for ")
            || collapsed.contains("impl crate::script_init::World for ")
            || collapsed.contains("impl script_init::World for ")
            || collapsed.contains("impl orpheus_statescript::script_init::World for ");
        if has_world_impl {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            hosts.push(rel);
        }
    }
    hosts.sort();
    assert_eq!(
        hosts,
        vec![
            "rust/crates/sim/src/room_script_world/mod.rs".to_owned(),
            "rust/crates/statescript/src/script_init/world.rs".to_owned(),
        ],
        "Expected exactly two production StateScript `impl World` hosts (RoomScriptWorld and EmptyWorld)"
    );
}

#[test]
fn zero_legacy_world_hosts_or_enum_wrappers() {
    let root = repo_root();

    // 1. Legacy dual-track world host directories/files must stay physically deleted.
    for forbidden_path in [
        "rust/crates/sim/src/script_player/world",
        "rust/crates/sim/src/script_enemy/world",
        "rust/crates/sim/src/game_combat/encounter/world.rs",
    ] {
        let full = root.join(forbidden_path);
        assert!(
            !full.exists(),
            "Legacy world host path must remain physically deleted: {forbidden_path}"
        );
    }

    // 2. Zero occurrences of retired legacy world host names anywhere under rust/ (except this gate file).
    let forbidden_names = [
        concat!("Body", "World"),
        concat!("Enemy", "World"),
        concat!("StockBot", "World"),
        concat!("Deployable", "World"),
        concat!("Gate", "World"),
        concat!("Encounter", "World"),
        concat!("SceneScript", "World"),
        concat!("EcsScript", "World"),
    ];
    let mut rs_files = Vec::new();
    collect_files_with_ext(&root.join("rust"), "rs", &mut rs_files);
    let mut violations = Vec::new();
    for path in &rs_files {
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        if rel == "rust/tests/code_quality_gates.rs" {
            continue;
        }
        let Ok(content) = fs::read_to_string(path) else {
            continue;
        };
        for (idx, line) in content.lines().enumerate() {
            for &name in &forbidden_names {
                if line.contains(name) {
                    violations.push(format!(
                        "{rel}:{}: contains retired host name `{name}`",
                        idx + 1
                    ));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Retired legacy world host names found in codebase:\n{}",
        violations.join("\n")
    );

    // 3. RoomScriptWorld must be a non-enum struct directly backed by (&mut EcsWorld, Entity).
    let host_path = root.join("rust/crates/sim/src/room_script_world/mod.rs");
    let host_content = fs::read_to_string(&host_path).expect("read room_script_world/mod.rs");
    let mut stripped = String::new();
    for line in host_content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        stripped.push_str(line.split("//").next().unwrap_or(""));
        stripped.push('\n');
    }
    assert!(
        stripped.contains("struct RoomScriptWorld"),
        "RoomScriptWorld must be declared as a struct in room_script_world/mod.rs"
    );
    assert!(
        !stripped.contains("enum RoomScriptWorld"),
        "RoomScriptWorld must NEVER be an enum wrapper"
    );
    assert!(
        stripped.contains("world:") && stripped.contains("subject:"),
        "RoomScriptWorld must carry direct ECS `(world, subject)` fields"
    );

    // 4. Zero actor-flavor enum world wrappers anywhere under room_script_world/.
    let mut rsw_files = Vec::new();
    collect_files_with_ext(
        &root.join("rust/crates/sim/src/room_script_world"),
        "rs",
        &mut rsw_files,
    );
    let forbidden_variants = [
        "Player(",
        "Enemy(",
        "StockBot(",
        "Deployable(",
        "Gate(",
        "Encounter(",
    ];
    for path in &rsw_files {
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let content = fs::read_to_string(path).expect("read room_script_world file");
        let mut in_enum = false;
        let mut brace_depth = 0i32;
        for (idx, line) in content.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("").trim();
            if code.starts_with("enum ") || code.contains(" enum ") {
                in_enum = true;
                brace_depth = 0;
            }
            if in_enum {
                brace_depth += code.matches('{').count() as i32;
                brace_depth -= code.matches('}').count() as i32;
                for &variant in &forbidden_variants {
                    assert!(
                        !code.contains(variant),
                        "{rel}:{}: actor-flavor enum wrapper `{variant}` is forbidden in room_script_world",
                        idx + 1
                    );
                }
                if brace_depth <= 0 && code.contains('}') {
                    in_enum = false;
                }
            }
        }
    }
}

#[test]
fn room_simulation_is_pure_single_ecs_world() {
    let root = repo_root();

    // 1. Parse `pub struct RoomSimulation { ... }` in game_combat/mod.rs and assert strictly 1 field (`world: World`).
    let combat_mod = fs::read_to_string(root.join("rust/crates/sim/src/game_combat/mod.rs"))
        .expect("read game_combat/mod.rs");
    let start = combat_mod
        .find("pub struct RoomSimulation")
        .expect("pub struct RoomSimulation declaration");
    let after = &combat_mod[start..];
    let open = after.find('{').expect("opening brace for RoomSimulation");
    let close = after[open + 1..]
        .find('}')
        .expect("closing brace for RoomSimulation");
    let body = &after[open + 1..open + 1 + close];
    let fields: Vec<String> = body
        .lines()
        .map(|l| l.split("//").next().unwrap_or("").trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(ToOwned::to_owned)
        .collect();
    assert_eq!(
        fields.len(),
        1,
        "RoomSimulation must have strictly 1 field (`world: World`), found: {fields:?}"
    );
    assert!(
        fields[0].contains("world:") && fields[0].contains("World"),
        "RoomSimulation's sole field must be `world: World`, found: {}",
        fields[0]
    );

    // 2. Assert core gameplay entities are real `#[derive(..., Component, ...)]` ECS components.
    let mut sim_files = Vec::new();
    collect_files_with_ext(&root.join("rust/crates/sim/src"), "rs", &mut sim_files);
    let mut component_structs = std::collections::BTreeSet::new();
    for path in &sim_files {
        let Ok(content) = fs::read_to_string(path) else {
            continue;
        };
        let lines: Vec<&str> = content.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed
                .strip_prefix("pub struct ")
                .or_else(|| trimmed.strip_prefix("pub(crate) struct "))
                .or_else(|| trimmed.strip_prefix("pub(super) struct "))
                .or_else(|| trimmed.strip_prefix("struct "))
            {
                let name = rest
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .next()
                    .unwrap_or("");
                if name.is_empty() {
                    continue;
                }
                let attr_start = i.saturating_sub(6);
                let has_component_derive = lines[attr_start..i].iter().any(|prev| {
                    let p = prev.trim();
                    p.starts_with("#[derive(") && p.contains("Component")
                });
                if has_component_derive {
                    component_structs.insert(name.to_owned());
                }
            }
        }
    }
    for required in [
        "PlayerBodyState",
        "BotState",
        "AdmittedFlight",
        "ObservedFlight",
        "EnemyProjectile",
        "DeployedMineComponent",
        "ActiveStatusScriptComponent",
        "HealthPackComponent",
        "RoomDeployable",
        "RoomPet",
        "GateComponent",
        "EncounterComponent",
    ] {
        assert!(
            component_structs.contains(required),
            "Gameplay entity `{required}` must derive `bevy_ecs::component::Component`"
        );
    }
}

#[test]
fn zero_hero_ability_rules_or_static_hero_bypasses() {
    let root = repo_root();

    // 1. Physically deleted hero_ability_rules files and any static *ability_rules*.json must not return.
    for forbidden_path in [
        "rust/crates/sim/src/hero_ability_rules.rs",
        "rust/crates/sim/src/hero_ability_rules_defaults.json",
    ] {
        let full = root.join(forbidden_path);
        assert!(
            !full.exists(),
            "Static hero ability rules file must remain physically deleted: {forbidden_path}"
        );
    }
    let mut json_files = Vec::new();
    collect_files_with_ext(&root.join("rust"), "json", &mut json_files);
    for path in &json_files {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        assert!(
            !name.contains("ability_rules") && !name.contains("hero_rules"),
            "Static hero/ability rules JSON is forbidden: {}",
            path.display()
        );
    }

    // 2. Zero occurrences of retired hero ability rules or hero-specific bypass helpers in non-test Rust code.
    let forbidden_tokens = [
        concat!("Hero", "AbilityRules"),
        concat!("hero_", "ability_rules"),
        concat!("scale_", "continuous_beam_damage"),
        concat!("attach_", "roadhog_hook_pull"),
        concat!("detonate_", "owner_concussion_mine"),
        concat!("apply_", "call_mech_crush"),
        concat!("SelfDestruct", "BombComponent"),
        concat!("is_", "ana_direct_rifle"),
        concat!("source_", "is_mercy"),
    ];
    let mut rs_files = Vec::new();
    collect_files_with_ext(&root.join("rust"), "rs", &mut rs_files);
    let mut violations = Vec::new();
    for path in &rs_files {
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        if rel == "rust/tests/code_quality_gates.rs" {
            continue;
        }
        let Ok(content) = fs::read_to_string(path) else {
            continue;
        };
        if is_test_source(path, &content) {
            continue;
        }
        for (line_no, trimmed, code) in production_code_lines(&content) {
            for token in forbidden_tokens {
                if code.contains(token) {
                    violations.push(format!("{rel}:{line_no}: forbidden `{token}` -> {trimmed}"));
                }
            }
        }
    }
    violations.sort();
    assert!(
        violations.is_empty(),
        "Hero ability rules and hero-specific combat bypasses are forbidden:\n{}",
        violations.join("\n")
    );
}

#[test]
fn zero_placement_tuples_or_hardcoded_pvp_hud_graphs() {
    let root = repo_root();

    // 1. PvP presentation profiles must not hardcode any 0x0580... graph GUIDs.
    for rel_json in [
        "rust/crates/sim/src/pvp_mode/payload_presentation.json",
        "rust/crates/sim/src/pvp_mode/control_presentation.json",
    ] {
        let content = fs::read_to_string(root.join(rel_json))
            .unwrap_or_else(|err| panic!("failed to read {rel_json}: {err}"));
        assert!(
            !content.to_ascii_lowercase().contains("0x0580"),
            "{rel_json} must not hardcode 0x0580 graph GUIDs"
        );
    }

    // 2. Assets derivation must not re-introduce eichenwalde_room_sign or hardcoded 0x0224 platform GUID.
    for (rel_path, forbidden) in [
        (
            "rust/crates/assets/src/maps/objectives.rs",
            "eichenwalde_room_sign",
        ),
        (
            "rust/crates/assets/src/maps/builders.rs",
            "eichenwalde_room_sign",
        ),
        (
            "rust/crates/assets/src/enriched/details.rs",
            "0x0580_0000_0000_0224",
        ),
    ] {
        let content = fs::read_to_string(root.join(rel_path))
            .unwrap_or_else(|err| panic!("failed to read {rel_path}: {err}"));
        assert!(
            !content.contains(forbidden),
            "{rel_path} must not contain `{forbidden}`"
        );
    }

    // 3. Runtime/sim/statescript non-test code must not contain placement tuples,
    //    hardcoded graph-ID lookup calls, or specific 0x0580 graph GUID literals.
    let scan_roots = [
        root.join("rust/crates/statescript/src"),
        root.join("rust/crates/sim/src"),
        root.join("rust/src"),
    ];
    let mut files = Vec::new();
    for dir in &scan_roots {
        collect_files_with_ext(dir, "rs", &mut files);
    }

    let forbidden_tokens = [
        "let placement = (",
        "(graph.index, node.pos)",
        ".index, node.pos)",
        "graphs.contains_key(&0x",
        "graphs.graph(0x",
        "self.graph(1, 0x",
        "attach_status_script(0x",
        "instance.graph == 0x",
        "instance.graph != 0x",
        "body.graph == 0x",
    ];
    let mut violations = Vec::new();
    for path in files {
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        if is_test_source(&path, &content) {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        for (line_no, trimmed, code) in production_code_lines(&content) {
            for token in forbidden_tokens {
                if code.contains(token) {
                    violations.push(format!("{rel}:{line_no}: forbidden `{token}` -> {trimmed}"));
                }
            }
            if code.contains("const ") && code.contains("GRAPH") && code.contains(": u32 = 0x") {
                violations.push(format!(
                    "{rel}:{line_no}: forbidden hardcoded graph-ID constant -> {trimmed}"
                ));
            }
            let lower = code.to_ascii_lowercase();
            let mut rest = lower.as_str();
            while let Some(pos) = rest.find("0x0580") {
                let tail = &rest[pos + 6..];
                let hex_tail: String = tail
                    .chars()
                    .take_while(|c| c.is_ascii_hexdigit() || *c == '_')
                    .collect();
                let digits: String = hex_tail.chars().filter(|c| *c != '_').collect();
                if !digits.is_empty() && digits.chars().any(|c| c != '0') {
                    violations.push(format!(
                        "{rel}:{line_no}: forbidden specific 0x0580 graph GUID literal -> {trimmed}"
                    ));
                    break;
                }
                rest = &rest[pos + 6..];
            }
        }
    }
    violations.sort();
    assert!(
        violations.is_empty(),
        "Placement tuples and hardcoded graph IDs are forbidden in runtime code:\n{}",
        violations.join("\n")
    );
}

fn contains_decimal_literal_after(code: &str, prefix: &str) -> bool {
    let mut rest = code;
    while let Some(pos) = rest.find(prefix) {
        let after = rest[pos + prefix.len()..].trim_start();
        if let Some(first) = after.chars().next() {
            if first.is_ascii_digit()
                && !after.starts_with("0x")
                && !after.starts_with("0X")
                && !after.starts_with("0b")
                && !after.starts_with("0o")
            {
                return true;
            }
        }
        rest = &rest[pos + prefix.len()..];
    }
    false
}

#[test]
fn zero_decimal_graph_ids_or_hero_guid_literals_and_cfg_test_bypasses() {
    // 1. Self-test `production_code_lines`: inline `#[cfg(test)] use ...;` and
    //    `#[cfg(test)] mod tests { ... }` must never mask subsequent production lines.
    let sample = r#"
#[cfg(test)]
use std::collections::HashMap;
fn prod_before() { Some(1).unwrap(); }
#[cfg(test)]
mod tests {
    fn in_test() { Some(2).unwrap(); }
}
fn prod_after() { Some(3).unwrap(); }
"#;
    let prod_lines: Vec<String> = production_code_lines(sample)
        .into_iter()
        .map(|(_, trimmed, _)| trimmed)
        .collect();
    assert!(
        prod_lines.iter().any(|l| l.contains("prod_before")),
        "inline `#[cfg(test)] use` must not hide following production code"
    );
    assert!(
        prod_lines.iter().any(|l| l.contains("prod_after")),
        "`#[cfg(test)] mod tests {{ ... }}` must not hide following production code"
    );
    assert!(
        !prod_lines.iter().any(|l| l.contains("in_test")),
        "`#[cfg(test)] mod tests {{ ... }}` body must be excluded from production lines"
    );

    // 2. Scan runtime/sim/statescript production code for decimal graph IDs and
    //    specific `0x02e0...` hero GUID literals.
    let root = repo_root();
    let scan_roots = [
        root.join("rust/crates/statescript/src"),
        root.join("rust/crates/sim/src"),
        root.join("rust/src"),
    ];
    let mut files = Vec::new();
    for dir in &scan_roots {
        collect_files_with_ext(dir, "rs", &mut files);
    }

    let decimal_graph_prefixes = [
        "graphs.graph(",
        "graphs.contains_key(&",
        "self.graph(1, ",
        "site.graph == ",
        "site.graph != ",
        "inst.graph == ",
        "inst.graph != ",
        "instance.graph == ",
        "instance.graph != ",
        "graph.index == ",
        "graph.index != ",
    ];

    let mut violations = Vec::new();
    for path in files {
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        if is_test_source(&path, &content) {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        for (line_no, trimmed, code) in production_code_lines(&content) {
            for prefix in decimal_graph_prefixes {
                if contains_decimal_literal_after(&code, prefix) {
                    violations.push(format!(
                        "{rel}:{line_no}: forbidden decimal graph ID after `{prefix}` -> {trimmed}"
                    ));
                }
            }
            let lower = code.to_ascii_lowercase();
            let mut rest = lower.as_str();
            while let Some(pos) = rest.find("0x02e0") {
                let tail = &rest[pos + 6..];
                let hex_tail: String = tail
                    .chars()
                    .take_while(|c| c.is_ascii_hexdigit() || *c == '_')
                    .collect();
                let digits: String = hex_tail.chars().filter(|c| *c != '_').collect();
                if !digits.is_empty() && digits.chars().any(|c| c != '0') {
                    violations.push(format!(
                        "{rel}:{line_no}: forbidden specific 0x02e0 hero GUID literal -> {trimmed}"
                    ));
                    break;
                }
                rest = &rest[pos + 6..];
            }
        }
    }
    violations.sort();
    assert!(
        violations.is_empty(),
        "Decimal graph IDs and specific 0x02e0 hero GUID literals are forbidden in runtime code:\n{}",
        violations.join("\n")
    );
}

fn collect_forbidden_ext_files(dir: &Path, forbidden_exts: &[&str], out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path
                .file_name()
                .is_some_and(|n| n == "target" || n == ".git")
            {
                continue;
            }
            collect_forbidden_ext_files(&path, forbidden_exts, out);
        } else if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            let lower = ext.to_ascii_lowercase();
            if forbidden_exts.iter().any(|&f| f == lower) {
                out.push(path);
            }
        }
    }
}

#[test]
fn zero_legacy_non_rust_scripts_remain() {
    let root = repo_root();
    for retired in ["scripts", "relay"] {
        assert!(
            !root.join(retired).exists(),
            "Retired non-Rust directory must stay physically deleted: {retired}/"
        );
    }

    let forbidden_exts = [
        "py", "pyc", "ps1", "sh", "cmd", "bat", "cpp", "c", "cc", "cxx", "h", "hpp", "cs",
    ];
    let mut hits = Vec::new();
    collect_forbidden_ext_files(root, &forbidden_exts, &mut hits);
    let mut rels: Vec<String> = hits
        .into_iter()
        .map(|p| {
            p.strip_prefix(root)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    rels.sort();
    assert!(
        rels.is_empty(),
        "Legacy non-Rust scripts/sources are forbidden in the pure-Rust repository:\n{}",
        rels.join("\n")
    );
}
