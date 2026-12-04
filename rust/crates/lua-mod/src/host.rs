use super::*;

struct ModHostEntry {
    active: ModScript,
    chunk_name: Arc<str>,
    source: Arc<str>,
    digest: [u8; 32],
    path: Option<PathBuf>,
}

pub struct ModHost {
    entries: Vec<ModHostEntry>,
    generation: u64,
    combined_digest: [u8; 32],
}

fn combine_digests(entries: &[ModHostEntry]) -> [u8; 32] {
    if entries.len() == 1 {
        return entries[0].digest;
    }
    let mut hasher = Sha256::new();
    for entry in entries {
        hasher.update(entry.digest);
    }
    hasher.finalize().into()
}

impl ModHost {
    pub fn from_source(chunk_name: &str, source: &str) -> Result<Self, ModScriptError> {
        let active = ModScript::from_source(chunk_name, source)?;
        let digest = sha256_bytes(source.as_bytes());
        Ok(Self {
            entries: vec![ModHostEntry {
                active,
                chunk_name: Arc::from(chunk_name),
                source: Arc::from(source),
                digest,
                path: None,
            }],
            generation: 1,
            combined_digest: digest,
        })
    }

    pub fn from_sources(sources: &[(&str, &str)]) -> Result<Self, ModScriptError> {
        if sources.is_empty() {
            return Err(ModScriptError::InvalidAbi(String::from(
                "mod stack must contain at least one script",
            )));
        }
        let mut entries = Vec::with_capacity(sources.len());
        for (chunk_name, source) in sources {
            let active = ModScript::from_source(chunk_name, source)?;
            let digest = sha256_bytes(source.as_bytes());
            entries.push(ModHostEntry {
                active,
                chunk_name: Arc::from(*chunk_name),
                source: Arc::from(*source),
                digest,
                path: None,
            });
        }
        let combined_digest = combine_digests(&entries);
        Ok(Self {
            entries,
            generation: 1,
            combined_digest,
        })
    }

    pub fn from_file(path: &Path) -> io::Result<Self> {
        Self::from_files(&[path.to_path_buf()])
    }

    pub fn from_files(paths: &[PathBuf]) -> io::Result<Self> {
        if paths.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "at least one mod script file path is required",
            ));
        }
        let mut entries = Vec::with_capacity(paths.len());
        for path in paths {
            let source = read_bounded_source(path)?;
            let name = format!("={}", path.display());
            let active = ModScript::from_source(&name, &source).map_err(io::Error::from)?;
            let digest = sha256_bytes(source.as_bytes());
            entries.push(ModHostEntry {
                active,
                chunk_name: Arc::from(name),
                source: Arc::from(source),
                digest,
                path: Some(path.clone()),
            });
        }
        let combined_digest = combine_digests(&entries);
        Ok(Self {
            entries,
            generation: 1,
            combined_digest,
        })
    }

    pub fn reload_source(
        &mut self,
        chunk_name: &str,
        source: &str,
    ) -> Result<ModStatus, ModScriptError> {
        let new_digest = sha256_bytes(source.as_bytes());
        if self.entries.len() == 1 && new_digest == self.combined_digest {
            return Ok(self.status(false));
        }
        let next = ModScript::from_source(chunk_name, source)?;
        let path = self.entries.first().and_then(|e| e.path.clone());
        self.entries = vec![ModHostEntry {
            active: next,
            chunk_name: Arc::from(chunk_name),
            source: Arc::from(source),
            digest: new_digest,
            path,
        }];
        self.combined_digest = new_digest;
        self.generation = self.generation.saturating_add(1);
        Ok(self.status(true))
    }

    pub fn reload_file(&mut self) -> io::Result<ModStatus> {
        let paths: Vec<PathBuf> = self.entries.iter().filter_map(|e| e.path.clone()).collect();
        if paths.is_empty() || paths.len() != self.entries.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "no mod script file path configured",
            ));
        }
        let mut next_entries = Vec::with_capacity(paths.len());
        for path in paths {
            let source = read_bounded_source(&path)?;
            let name = format!("={}", path.display());
            let active = ModScript::from_source(&name, &source).map_err(io::Error::from)?;
            let digest = sha256_bytes(source.as_bytes());
            next_entries.push(ModHostEntry {
                active,
                chunk_name: Arc::from(name),
                source: Arc::from(source),
                digest,
                path: Some(path),
            });
        }
        let new_combined = combine_digests(&next_entries);
        if new_combined == self.combined_digest {
            return Ok(self.status(false));
        }
        self.entries = next_entries;
        self.combined_digest = new_combined;
        self.generation = self.generation.saturating_add(1);
        Ok(self.status(true))
    }

    /// Instantiate a completely isolated Lua 5.4 VM for a single room (first mod in stack).
    pub fn instantiate_for_room(&self) -> Result<(u64, ModScript), ModScriptError> {
        let first = &self.entries[0];
        let script = ModScript::from_source(&first.chunk_name, &first.source)?;
        Ok((self.generation, script))
    }

    /// Instantiate the entire composable Layer 3 Super-Mod stack with one isolated
    /// 512 KiB Lua 5.4 VM per mod in load order.
    pub fn instantiate_stack_for_room(&self) -> Result<(u64, Vec<ModScript>), ModScriptError> {
        let mut scripts = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            scripts.push(ModScript::from_source(&entry.chunk_name, &entry.source)?);
        }
        Ok((self.generation, scripts))
    }

    pub fn stack_statuses(&self, changed: bool) -> Vec<ModStatus> {
        self.entries
            .iter()
            .map(|entry| {
                let info = entry.active.info();
                ModStatus {
                    name: info.name.clone(),
                    version: info.version.clone(),
                    author: info.author.clone(),
                    abi_version: entry.active.abi_version(),
                    generation: self.generation,
                    digest: hex_digest(&entry.digest),
                    changed,
                }
            })
            .collect()
    }

    pub fn status(&self, changed: bool) -> ModStatus {
        let first = &self.entries[0];
        let info = first.active.info();
        let name = if self.entries.len() == 1 {
            info.name.clone()
        } else {
            self.entries
                .iter()
                .map(|e| e.active.info().name.as_str())
                .collect::<Vec<_>>()
                .join(" + ")
        };
        ModStatus {
            name,
            version: info.version.clone(),
            author: info.author.clone(),
            abi_version: self
                .entries
                .iter()
                .map(|e| e.active.abi_version())
                .max()
                .unwrap_or(MOD_ABI_VERSION),
            generation: self.generation,
            digest: hex_digest(&self.combined_digest),
            changed,
        }
    }

    pub fn script(&self) -> &ModScript {
        &self.entries[0].active
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

pub(super) fn read_bounded_source(path: &Path) -> io::Result<String> {
    let metadata = fs::metadata(path)?;
    if metadata.len() > MOD_MAX_SOURCE_BYTES as u64 {
        let bytes = usize::try_from(metadata.len()).unwrap_or(usize::MAX);
        return Err(ModScriptError::SourceTooLarge {
            bytes,
            max: MOD_MAX_SOURCE_BYTES,
        }
        .into());
    }
    fs::read_to_string(path)
}

pub(super) fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

pub(super) fn sha256_seed(bytes: &[u8]) -> u64 {
    let digest = sha256_bytes(bytes);
    let seed = u64::from_le_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ]);
    if seed == 0 {
        0x9e37_79b9_7f4a_7c15
    } else {
        seed
    }
}

pub(super) fn hex_digest(digest: &[u8; 32]) -> String {
    let mut out = String::with_capacity(16);
    for byte in &digest[..8] {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub(super) fn build_sandbox_env(lua: &Lua, rng_seed: u64) -> mlua::Result<Table> {
    let env = lua.create_table()?;
    let globals = lua.globals();

    // 1. Safe pure base functions (never load/dofile/loadfile/collectgarbage/raw*_metatable).
    for name in [
        "tostring", "tonumber", "pairs", "ipairs", "next", "type", "select", "pcall", "xpcall",
        "error", "assert", "rawget", "rawset", "rawequal", "rawlen",
    ] {
        if let Ok(val) = globals.raw_get::<Value>(name) {
            if !val.is_nil() {
                env.raw_set(name, val)?;
            }
        }
    }

    // 2. Safe pure `table` library.
    if let Ok(Value::Table(src_table)) = globals.raw_get::<Value>("table") {
        let tbl = lua.create_table()?;
        for name in [
            "insert", "remove", "sort", "concat", "unpack", "move", "pack",
        ] {
            if let Ok(val) = src_table.raw_get::<Value>(name) {
                if !val.is_nil() {
                    tbl.raw_set(name, val)?;
                }
            }
        }
        env.raw_set("table", tbl)?;
    }

    // 3. Safe pure `string` library (omits `dump`, bounds `rep` to MOD_MAX_STRING_REP_BYTES).
    if let Ok(Value::Table(src_string)) = globals.raw_get::<Value>("string") {
        let str_tbl = lua.create_table()?;
        for name in [
            "byte", "char", "find", "format", "gmatch", "gsub", "len", "lower", "match", "reverse",
            "sub", "upper",
        ] {
            if let Ok(val) = src_string.raw_get::<Value>(name) {
                if !val.is_nil() {
                    str_tbl.raw_set(name, val)?;
                }
            }
        }
        str_tbl.raw_set(
            "rep",
            lua.create_function(|_, (s, n, sep): (String, i64, Option<String>)| {
                if n <= 0 {
                    return Ok(String::new());
                }
                let sep = sep.unwrap_or_default();
                let count = n as usize;
                let total = s
                    .len()
                    .saturating_mul(count)
                    .saturating_add(sep.len().saturating_mul(count.saturating_sub(1)));
                if total > MOD_MAX_STRING_REP_BYTES {
                    return Err(mlua::Error::runtime("string.rep exceeded sandbox limit"));
                }
                let mut out = String::with_capacity(total);
                for i in 0..count {
                    if i > 0 && !sep.is_empty() {
                        out.push_str(&sep);
                    }
                    out.push_str(&s);
                }
                Ok(out)
            })?,
        )?;
        env.raw_set("string", str_tbl)?;
    }

    // 4. Safe `utf8` library.
    if let Ok(Value::Table(src_utf8)) = globals.raw_get::<Value>("utf8") {
        let utf8_tbl = lua.create_table()?;
        for name in ["char", "codepoint", "codes", "len", "offset", "charpattern"] {
            if let Ok(val) = src_utf8.raw_get::<Value>(name) {
                if !val.is_nil() {
                    utf8_tbl.raw_set(name, val)?;
                }
            }
        }
        env.raw_set("utf8", utf8_tbl)?;
    }

    // 5. Full safe `math` library + Workshop helpers (`clamp`, `lerp`, `round`, deterministic `random`).
    let math = lua.create_table()?;
    if let Ok(Value::Table(src_math)) = globals.raw_get::<Value>("math") {
        for name in [
            "abs",
            "acos",
            "asin",
            "atan",
            "ceil",
            "cos",
            "deg",
            "exp",
            "floor",
            "fmod",
            "huge",
            "log",
            "max",
            "maxinteger",
            "min",
            "mininteger",
            "modf",
            "pi",
            "rad",
            "sin",
            "sqrt",
            "tan",
            "tointeger",
            "type",
            "ult",
        ] {
            if let Ok(val) = src_math.raw_get::<Value>(name) {
                if !val.is_nil() {
                    math.raw_set(name, val)?;
                }
            }
        }
    }
    math.raw_set(
        "clamp",
        lua.create_function(|_, (x, lo, hi): (f64, f64, f64)| {
            Ok(if lo <= hi {
                x.clamp(lo, hi)
            } else {
                x.clamp(hi, lo)
            })
        })?,
    )?;
    math.raw_set(
        "lerp",
        lua.create_function(|_, (a, b, t): (f64, f64, f64)| Ok(a + (b - a) * t))?,
    )?;
    math.raw_set("round", lua.create_function(|_, x: f64| Ok(x.round()))?)?;
    let rng = Arc::new(AtomicU64::new(rng_seed));
    let rng_ref = Arc::clone(&rng);
    math.raw_set(
        "random",
        lua.create_function(move |_, (a, b): (Option<i64>, Option<i64>)| {
            // xorshift64* deterministic PRNG isolated per room VM.
            let mut x = rng_ref.load(Ordering::Relaxed);
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            rng_ref.store(x, Ordering::Relaxed);
            let next = x.wrapping_mul(0x2545_f491_4f6c_dd1d);
            match (a, b) {
                (None, None) => {
                    let frac = ((next >> 11) as f64) * (1.0 / ((1u64 << 53) as f64));
                    Ok(Value::Number(frac))
                }
                (Some(upper), None) => {
                    if upper < 1 {
                        return Err(mlua::Error::runtime("math.random upper bound must be >= 1"));
                    }
                    let span = upper as u64;
                    Ok(Value::Integer((next % span) as i64 + 1))
                }
                (Some(low), Some(high)) => {
                    if low > high {
                        return Err(mlua::Error::runtime("math.random interval is empty"));
                    }
                    let span = (high as i128 - low as i128 + 1) as u128;
                    let offset = (u128::from(next) % span) as i128;
                    Ok(Value::Integer((low as i128 + offset) as i64))
                }
                (None, Some(_)) => Err(mlua::Error::runtime("invalid math.random arguments")),
            }
        })?,
    )?;
    env.raw_set("math", math)?;

    // 6. Built-in pure `vec3` utility library for Workshop spatial math.
    let vec3 = lua.create_table()?;
    vec3.raw_set(
        "new",
        lua.create_function(|lua, (x, y, z): (f64, f64, f64)| make_vec3(lua, [x, y, z]))?,
    )?;
    vec3.raw_set(
        "add",
        lua.create_function(|lua, (a, b): (Table, Table)| {
            let a = read_vec3_table(&a)?;
            let b = read_vec3_table(&b)?;
            make_vec3(lua, [a[0] + b[0], a[1] + b[1], a[2] + b[2]])
        })?,
    )?;
    vec3.raw_set(
        "sub",
        lua.create_function(|lua, (a, b): (Table, Table)| {
            let a = read_vec3_table(&a)?;
            let b = read_vec3_table(&b)?;
            make_vec3(lua, [a[0] - b[0], a[1] - b[1], a[2] - b[2]])
        })?,
    )?;
    vec3.raw_set(
        "scale",
        lua.create_function(|lua, (a, s): (Table, f64)| {
            let a = read_vec3_table(&a)?;
            make_vec3(lua, [a[0] * s, a[1] * s, a[2] * s])
        })?,
    )?;
    vec3.raw_set(
        "dot",
        lua.create_function(|_, (a, b): (Table, Table)| {
            let a = read_vec3_table(&a)?;
            let b = read_vec3_table(&b)?;
            Ok(a[0] * b[0] + a[1] * b[1] + a[2] * b[2])
        })?,
    )?;
    vec3.raw_set(
        "cross",
        lua.create_function(|lua, (a, b): (Table, Table)| {
            let a = read_vec3_table(&a)?;
            let b = read_vec3_table(&b)?;
            make_vec3(
                lua,
                [
                    a[1] * b[2] - a[2] * b[1],
                    a[2] * b[0] - a[0] * b[2],
                    a[0] * b[1] - a[1] * b[0],
                ],
            )
        })?,
    )?;
    vec3.raw_set(
        "len",
        lua.create_function(|_, a: Table| {
            let a = read_vec3_table(&a)?;
            Ok((a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt())
        })?,
    )?;
    vec3.raw_set(
        "dist",
        lua.create_function(|_, (a, b): (Table, Table)| {
            let a = read_vec3_table(&a)?;
            let b = read_vec3_table(&b)?;
            let dx = a[0] - b[0];
            let dy = a[1] - b[1];
            let dz = a[2] - b[2];
            Ok((dx * dx + dy * dy + dz * dz).sqrt())
        })?,
    )?;
    vec3.raw_set(
        "normalize",
        lua.create_function(|lua, a: Table| {
            let a = read_vec3_table(&a)?;
            let len = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
            if len > 1e-9 {
                make_vec3(lua, [a[0] / len, a[1] / len, a[2] / len])
            } else {
                make_vec3(lua, [0.0, 0.0, 0.0])
            }
        })?,
    )?;
    vec3.raw_set(
        "lerp",
        lua.create_function(|lua, (a, b, t): (Table, Table, f64)| {
            let a = read_vec3_table(&a)?;
            let b = read_vec3_table(&b)?;
            make_vec3(
                lua,
                [
                    a[0] + (b[0] - a[0]) * t,
                    a[1] + (b[1] - a[1]) * t,
                    a[2] + (b[2] - a[2]) * t,
                ],
            )
        })?,
    )?;
    env.raw_set("vec3", vec3)?;

    // 7. Read-only Workshop constant helpers (`OW`).
    let ow = lua.create_table()?;
    ow.raw_set("ABI_VERSION", i64::from(MOD_ABI_VERSION))?;
    let status = lua.create_table()?;
    for (k, v) in [
        ("STUN", "stun"),
        ("SLEEP", "sleep"),
        ("FREEZE", "freeze"),
        ("ANTI_HEAL", "anti_heal"),
        ("HEAL_BOOST", "heal_boost"),
        ("HACK", "hack"),
        ("INVULNERABLE", "invulnerable"),
        ("CC_IMMUNE", "cc_immune"),
    ] {
        status.raw_set(k, v)?;
    }
    ow.raw_set("STATUS", status)?;
    let bot_ai = lua.create_table()?;
    for (k, v) in [
        ("DEFAULT", "default"),
        ("IDLE", "idle"),
        ("DANCE", "dance"),
        ("FOLLOW", "follow"),
        ("PATROL", "patrol"),
        ("COMBAT", "combat"),
    ] {
        bot_ai.raw_set(k, v)?;
    }
    ow.raw_set("BOT_AI", bot_ai)?;
    let comms = lua.create_table()?;
    for (k, v) in [
        ("HELLO", "hello"),
        ("NEED_HEALING", "need_healing"),
        ("THANKS", "thanks"),
    ] {
        comms.raw_set(k, v)?;
    }
    ow.raw_set("COMMS", comms)?;
    env.raw_set("OW", ow)?;

    Ok(env)
}

pub(super) fn build_world_query_table<'scope, 'env>(
    lua: &Lua,
    scope: &'scope mlua::Scope<'scope, 'env>,
    world: &'env dyn ModWorldView,
) -> mlua::Result<Table> {
    let tbl = lua.create_table()?;

    tbl.raw_set(
        "raycast",
        scope.create_function(move |lua, (origin, dir, max_dist): (Table, Table, f64)| {
            let origin = read_vec3_table(&origin)?;
            let dir = read_vec3_table(&dir)?;
            let max_dist = if max_dist.is_finite() && max_dist > 0.0 {
                max_dist.clamp(0.01, 500.0)
            } else {
                50.0
            };
            let out = lua.create_table()?;
            if let Some(hit) = world.raycast(origin, dir, max_dist) {
                out.raw_set("hit", true)?;
                out.raw_set("distance", hit.distance)?;
                out.raw_set("point", make_vec3(lua, hit.point)?)?;
                out.raw_set("normal", make_vec3(lua, hit.normal)?)?;
            } else {
                out.raw_set("hit", false)?;
            }
            Ok(out)
        })?,
    )?;

    tbl.raw_set(
        "distance",
        scope.create_function(|_, (a, b): (Table, Table)| {
            let a = read_vec3_table(&a)?;
            let b = read_vec3_table(&b)?;
            let dx = a[0] - b[0];
            let dy = a[1] - b[1];
            let dz = a[2] - b[2];
            Ok((dx * dx + dy * dy + dz * dz).sqrt())
        })?,
    )?;

    tbl.raw_set(
        "players_in_radius",
        scope.create_function(
            move |lua, (center, radius, team): (Table, f64, Option<i64>)| {
                let center = read_vec3_table(&center)?;
                let radius = if radius.is_finite() && radius >= 0.0 {
                    radius.min(500.0)
                } else {
                    0.0
                };
                let team = team.and_then(|t| u8::try_from(t).ok());
                let list = lua.create_table()?;
                for (idx, snap) in world
                    .players_in_radius(center, radius, team)
                    .iter()
                    .enumerate()
                {
                    list.raw_set(idx + 1, marshal_player(lua, snap)?)?;
                }
                Ok(list)
            },
        )?,
    )?;

    tbl.raw_set(
        "get_entity",
        scope.create_function(move |lua, entity: i64| {
            let Ok(id) = u32::try_from(entity) else {
                return Ok(Value::Nil);
            };
            match world.get_entity(id) {
                Some(snap) => Ok(Value::Table(marshal_player(lua, &snap)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    tbl.raw_set(
        "find_hero",
        scope.create_function(move |lua, query: String| match world.find_hero(&query) {
            Some(hero) => Ok(Value::Table(marshal_hero(lua, &hero)?)),
            None => Ok(Value::Nil),
        })?,
    )?;

    tbl.raw_set(
        "heroes",
        scope.create_function(move |lua, ()| {
            let list = lua.create_table()?;
            for (idx, hero) in world.heroes().iter().enumerate() {
                list.raw_set(idx + 1, marshal_hero(lua, hero)?)?;
            }
            Ok(list)
        })?,
    )?;

    Ok(tbl)
}

pub(super) fn make_vec3(lua: &Lua, v: [f64; 3]) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.raw_set(1, v[0])?;
    t.raw_set(2, v[1])?;
    t.raw_set(3, v[2])?;
    Ok(t)
}

pub(super) fn read_vec3_table(table: &Table) -> mlua::Result<[f64; 3]> {
    let mut out = [0.0; 3];
    for (idx, slot) in out.iter_mut().enumerate() {
        let entry = table.raw_get::<Value>(idx + 1)?;
        let num = match entry {
            Value::Number(v) => v,
            Value::Integer(v) => v as f64,
            _ => return Err(mlua::Error::runtime("vec3 element must be a number")),
        };
        if !num.is_finite() {
            return Err(mlua::Error::runtime("vec3 element must be finite"));
        }
        *slot = num;
    }
    Ok(out)
}

pub(super) fn optional_fn(table: &Table, name: &str) -> Result<Option<Function>, ModScriptError> {
    let value = table.raw_get::<Value>(name).map_err(map_mlua_error)?;
    match value {
        Value::Nil => Ok(None),
        Value::Function(func) => Ok(Some(func)),
        _ => Err(ModScriptError::InvalidAbi(format!(
            "mod script field `{name}` must be a function or nil"
        ))),
    }
}

pub(super) fn parse_info(table: &Table) -> Result<ModInfo, ModScriptError> {
    let mut info = ModInfo::default();
    let val = table.raw_get::<Value>("info").map_err(map_mlua_error)?;
    let Value::Table(tbl) = val else {
        return Ok(info);
    };
    if let Some(name) = optional_string(&tbl, "name")? {
        info.name = name;
    }
    if let Some(version) = optional_string(&tbl, "version")? {
        info.version = version;
    }
    if let Some(author) = optional_string(&tbl, "author")? {
        info.author = author;
    }
    if let Some(description) = optional_string(&tbl, "description")? {
        info.description = description;
    }
    Ok(info)
}

pub(super) fn parse_rules(table: &Table) -> Result<ModRules, ModScriptError> {
    let mut rules = ModRules::default();
    let val = table.raw_get::<Value>("rules").map_err(map_mlua_error)?;
    let Value::Table(tbl) = val else {
        return Ok(rules);
    };
    if let Some(scale) = optional_scale(&tbl, "damage_scale")? {
        rules.damage_scale = scale;
    }
    if let Some(scale) = optional_scale(&tbl, "healing_scale")? {
        rules.healing_scale = scale;
    }
    if let Some(scale) = optional_scale(&tbl, "gravity_scale")? {
        rules.gravity_scale = scale;
    }
    if let Some(scale) = optional_scale(&tbl, "speed_scale")? {
        rules.speed_scale = scale;
    }
    if let Some(scale) = optional_scale(&tbl, "ult_charge_scale")? {
        rules.ult_charge_scale = scale;
    }
    if let Some(scale) = optional_scale(&tbl, "cooldown_scale")? {
        rules.cooldown_scale = scale;
    }
    if let Some(scale) = optional_scale(&tbl, "time_scale")? {
        rules.time_scale = scale.clamp(0.1, 3.0);
    }
    let ff = tbl
        .raw_get::<Value>("friendly_fire")
        .map_err(map_mlua_error)?;
    if let Value::Boolean(enabled) = ff {
        rules.friendly_fire = enabled;
    }
    Ok(rules)
}

pub(super) fn optional_string(table: &Table, key: &str) -> Result<Option<String>, ModScriptError> {
    let value = table.raw_get::<Value>(key).map_err(map_mlua_error)?;
    match value {
        Value::Nil => Ok(None),
        Value::String(text) => {
            let s = text
                .to_str()
                .map_err(|err| ModScriptError::InvalidAbi(err.to_string()))?;
            Ok(Some(s.trim().to_owned()))
        }
        _ => Err(ModScriptError::InvalidAbi(format!(
            "field `{key}` must be a string"
        ))),
    }
}

pub(super) fn optional_scale(table: &Table, key: &str) -> Result<Option<f64>, ModScriptError> {
    let value = table.raw_get::<Value>(key).map_err(map_mlua_error)?;
    if matches!(value, Value::Nil) {
        return Ok(None);
    }
    let scale = parse_non_negative_f64_value(value, key)?;
    if scale > 10.0 {
        return Err(ModScriptError::InvalidAbi(format!(
            "rule `{key}` ({scale}) must be within [0.0, 10.0]"
        )));
    }
    Ok(Some(scale))
}

pub(super) fn marshal_hero(lua: &Lua, hero: &ModHeroInfo) -> mlua::Result<Table> {
    let tbl = lua.create_table()?;
    tbl.raw_set("guid", hero.guid as i64)?;
    tbl.raw_set("name", hero.name.as_str())?;
    tbl.raw_set("role", hero.role.as_str())?;
    Ok(tbl)
}

pub(super) fn marshal_context(lua: &Lua, ctx: &ModRoomContext) -> mlua::Result<Table> {
    let tbl = lua.create_table()?;
    tbl.raw_set("abi_version", i64::from(MOD_ABI_VERSION))?;
    tbl.raw_set("tick", i64::from(ctx.tick))?;
    tbl.raw_set("elapsed_secs", ctx.elapsed_secs)?;
    tbl.raw_set("map_guid", ctx.map_guid as i64)?;
    tbl.raw_set("mode_guid", ctx.mode_guid as i64)?;
    tbl.raw_set("player_count", i64::try_from(ctx.player_count).unwrap_or(0))?;
    tbl.raw_set("time_scale", ctx.time_scale)?;
    if let Some(sender_entity) = ctx.sender_entity {
        tbl.raw_set("sender_entity", i64::from(sender_entity))?;
    }
    let rules = lua.create_table()?;
    rules.raw_set("damage_scale", ctx.rules.damage_scale)?;
    rules.raw_set("healing_scale", ctx.rules.healing_scale)?;
    rules.raw_set("gravity_scale", ctx.rules.gravity_scale)?;
    rules.raw_set("speed_scale", ctx.rules.speed_scale)?;
    rules.raw_set("ult_charge_scale", ctx.rules.ult_charge_scale)?;
    rules.raw_set("cooldown_scale", ctx.rules.cooldown_scale)?;
    rules.raw_set("time_scale", ctx.rules.time_scale)?;
    rules.raw_set("friendly_fire", ctx.rules.friendly_fire)?;
    tbl.raw_set("rules", rules)?;

    let players = lua.create_table()?;
    for (idx, p) in ctx.players.iter().enumerate() {
        players.raw_set(idx + 1, marshal_player(lua, p)?)?;
    }
    tbl.raw_set("players", players)?;

    let bots = lua.create_table()?;
    for (idx, b) in ctx.bots.iter().enumerate() {
        bots.raw_set(idx + 1, marshal_player(lua, b)?)?;
    }
    tbl.raw_set("bots", bots)?;
    Ok(tbl)
}

pub(super) fn marshal_player(lua: &Lua, player: &ModPlayerSnapshot) -> mlua::Result<Table> {
    let tbl = lua.create_table()?;
    tbl.raw_set("entity", i64::from(player.entity))?;
    tbl.raw_set("name", player.name.as_str())?;
    tbl.raw_set("team", i64::from(player.team))?;
    tbl.raw_set("hero_guid", player.hero_guid as i64)?;
    tbl.raw_set("hero_name", player.hero_name.as_str())?;
    tbl.raw_set("health", player.health)?;
    tbl.raw_set("max_health", player.max_health)?;
    tbl.raw_set("ult_charge", player.ult_charge)?;
    tbl.raw_set("yaw", player.yaw)?;
    tbl.raw_set("pitch", player.pitch)?;
    tbl.raw_set("alive", player.alive)?;
    tbl.raw_set("crouching", player.crouching)?;
    tbl.raw_set("grounded", player.grounded)?;
    tbl.raw_set("emoting", player.emoting)?;
    tbl.raw_set("is_bot", player.is_bot)?;
    tbl.raw_set("position", make_vec3(lua, player.position)?)?;
    tbl.raw_set("velocity", make_vec3(lua, player.velocity)?)?;
    tbl.raw_set("facing", make_vec3(lua, player.facing)?)?;
    Ok(tbl)
}

pub(super) fn parse_actions_or_nil(value: Value) -> Result<Vec<ModAction>, ModScriptError> {
    if matches!(value, Value::Nil) {
        return Ok(Vec::new());
    }
    let Value::Table(table) = value else {
        return Err(ModScriptError::InvalidAction(String::from(
            "hook must return nil or an action array table",
        )));
    };
    let raw_len = table.raw_len();
    if raw_len > MOD_MAX_ACTIONS_PER_EVENT {
        return Err(ModScriptError::ActionBudgetExceeded {
            count: raw_len,
            max: MOD_MAX_ACTIONS_PER_EVENT,
        });
    }
    let mut actions = Vec::with_capacity(raw_len);
    for idx in 1..=raw_len {
        let entry = table.raw_get::<Value>(idx).map_err(map_mlua_error)?;
        let Value::Table(action_tbl) = entry else {
            return Err(ModScriptError::InvalidAction(format!(
                "action at index {idx} must be a table"
            )));
        };
        actions.push(parse_single_action(&action_tbl)?);
    }
    Ok(actions)
}

pub(super) fn parse_single_action(table: &Table) -> Result<ModAction, ModScriptError> {
    let kind_val = table.raw_get::<Value>("kind").map_err(map_mlua_error)?;
    let Value::String(kind_str) = kind_val else {
        return Err(ModScriptError::InvalidAction(String::from(
            "action must contain string field `kind`",
        )));
    };
    let kind = kind_str
        .to_str()
        .map_err(|err| ModScriptError::InvalidAction(format!("invalid action kind: {err}")))?;

    match &*kind {
        "set_health" => Ok(ModAction::SetHealth {
            entity: parse_u32_field(table, "entity")?,
            health: parse_non_negative_f64_field(table, "health")?,
        }),
        "damage" => Ok(ModAction::Damage {
            entity: parse_u32_field(table, "entity")?,
            amount: parse_non_negative_f64_field(table, "amount")?,
        }),
        "heal" => Ok(ModAction::Heal {
            entity: parse_u32_field(table, "entity")?,
            amount: parse_non_negative_f64_field(table, "amount")?,
        }),
        "kill" => Ok(ModAction::Kill {
            entity: parse_u32_field(table, "entity")?,
        }),
        "respawn" => Ok(ModAction::Respawn {
            entity: parse_u32_field(table, "entity")?,
        }),
        "add_health_pool" => Ok(ModAction::AddHealthPool {
            entity: parse_u32_field(table, "entity")?,
            kind: parse_required_string_field(table, "pool")
                .or_else(|_| parse_required_string_field(table, "pool_kind"))?,
            amount: parse_non_negative_f64_field(table, "amount")?,
        }),
        "apply_impulse" => Ok(ModAction::ApplyImpulse {
            entity: parse_u32_field(table, "entity")?,
            velocity: parse_vec3_field(table, "velocity")?,
        }),
        "set_velocity" => Ok(ModAction::SetVelocity {
            entity: parse_u32_field(table, "entity")?,
            velocity: parse_vec3_field(table, "velocity")?,
        }),
        "teleport" => Ok(ModAction::Teleport {
            entity: parse_u32_field(table, "entity")?,
            position: parse_vec3_field(table, "position")?,
        }),
        "set_facing" => Ok(ModAction::SetFacing {
            entity: parse_u32_field(table, "entity")?,
            yaw: parse_finite_f64_field(table, "yaw")?,
            pitch: parse_optional_finite_f64_field(table, "pitch")?.unwrap_or(0.0),
        }),
        "set_speed_scale" => Ok(ModAction::SetSpeedScale {
            entity: parse_u32_field(table, "entity")?,
            scale: parse_bounded_scale_field(table, "scale")?,
        }),
        "set_gravity_scale" => Ok(ModAction::SetGravityScale {
            entity: parse_u32_field(table, "entity")?,
            scale: parse_bounded_scale_field(table, "scale")?,
        }),
        "set_damage_scale" => Ok(ModAction::SetDamageScale {
            entity: parse_u32_field(table, "entity")?,
            scale: parse_bounded_scale_field(table, "scale")?,
        }),
        "set_damage_taken_scale" => Ok(ModAction::SetDamageTakenScale {
            entity: parse_u32_field(table, "entity")?,
            scale: parse_bounded_scale_field(table, "scale")?,
        }),
        "set_healing_scale" => Ok(ModAction::SetHealingScale {
            entity: parse_u32_field(table, "entity")?,
            scale: parse_bounded_scale_field(table, "scale")?,
        }),
        "play_emote" => {
            let slot = parse_optional_u8_field(table, "slot")?.unwrap_or(0).min(3);
            Ok(ModAction::PlayEmote {
                entity: parse_u32_field(table, "entity")?,
                slot,
            })
        }
        "play_voiceline" => {
            let slot = parse_optional_u8_field(table, "slot")?.unwrap_or(0).min(3);
            Ok(ModAction::PlayVoiceline {
                entity: parse_u32_field(table, "entity")?,
                slot,
            })
        }
        "place_spray" => {
            let slot = parse_optional_u8_field(table, "slot")?.unwrap_or(0).min(3);
            Ok(ModAction::PlaceSpray {
                entity: parse_u32_field(table, "entity")?,
                slot,
            })
        }
        "communication" => Ok(ModAction::Communication {
            entity: parse_u32_field(table, "entity")?,
            kind: parse_required_string_field(table, "message")
                .or_else(|_| parse_required_string_field(table, "comm"))?,
        }),
        "play_voice_cue" => Ok(ModAction::PlayVoiceCue {
            entity: parse_u32_field(table, "entity")?,
            stimulus: parse_u64_field(table, "stimulus")?,
        }),
        "set_hero" => {
            let hero_val = table.raw_get::<Value>("hero").map_err(map_mlua_error)?;
            let hero = match hero_val {
                Value::String(s) => s
                    .to_str()
                    .map_err(|err| ModScriptError::InvalidAction(err.to_string()))?
                    .trim()
                    .to_owned(),
                Value::Integer(guid) => format!("0x{:016X}", guid as u64),
                _ => {
                    return Err(ModScriptError::InvalidAction(String::from(
                        "set_hero `hero` must be a hero name string or GUID integer",
                    )));
                }
            };
            Ok(ModAction::SetHero {
                entity: parse_u32_field(table, "entity")?,
                hero,
            })
        }
        "set_status" => Ok(ModAction::SetStatus {
            entity: parse_u32_field(table, "entity")?,
            status: parse_required_string_field(table, "status")?,
            duration: parse_non_negative_f64_field(table, "duration")?.clamp(0.05, 120.0),
        }),
        "clear_status" => Ok(ModAction::ClearStatus {
            entity: parse_u32_field(table, "entity")?,
            status: optional_string(table, "status")?.unwrap_or_else(|| String::from("all")),
        }),
        "set_ult_charge" => Ok(ModAction::SetUltCharge {
            entity: parse_u32_field(table, "entity")?,
            percent: parse_non_negative_f64_field(table, "percent")?.clamp(0.0, 100.0),
        }),
        "add_ult_charge" => Ok(ModAction::AddUltCharge {
            entity: parse_u32_field(table, "entity")?,
            amount: parse_finite_f64_field(table, "amount")?.clamp(-10_000.0, 10_000.0),
        }),
        "reset_cooldowns" => Ok(ModAction::ResetCooldowns {
            entity: parse_u32_field(table, "entity")?,
        }),
        "set_skin" => {
            let entity = parse_u32_field(table, "entity")?;
            let skin_val = table.raw_get::<Value>("skin").map_err(map_mlua_error)?;
            let skin = match skin_val {
                Value::Integer(raw) if raw >= 0 => ModSkinTarget::Guid(raw as u64),
                Value::Number(v) if v.is_finite() && v >= 0.0 && v.fract() == 0.0 => {
                    ModSkinTarget::Guid(v as u64)
                }
                Value::String(s) => {
                    let text = s
                        .to_str()
                        .map_err(|err| ModScriptError::InvalidAction(err.to_string()))?
                        .trim()
                        .to_owned();
                    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
                        let guid = u64::from_str_radix(hex, 16).map_err(|_| {
                            ModScriptError::InvalidAction(format!("invalid hex skin GUID `{text}`"))
                        })?;
                        ModSkinTarget::Guid(guid)
                    } else if let Ok(guid) = text.parse::<u64>() {
                        ModSkinTarget::Guid(guid)
                    } else {
                        ModSkinTarget::Name(text)
                    }
                }
                _ => {
                    return Err(ModScriptError::InvalidAction(String::from(
                        "set_skin `skin` must be a u64 GUID, hex string, or skin name",
                    )));
                }
            };
            Ok(ModAction::SetSkin { entity, skin })
        }
        "set_weapon_skin" => {
            let entity = parse_u32_field(table, "entity")?;
            let golden = match table.raw_get::<Value>("golden").map_err(map_mlua_error)? {
                Value::Boolean(b) => b,
                _ => {
                    return Err(ModScriptError::InvalidAction(String::from(
                        "set_weapon_skin `golden` must be a boolean",
                    )));
                }
            };
            Ok(ModAction::SetWeaponSkin { entity, golden })
        }
        "clear_skin_override" => Ok(ModAction::ClearSkinOverride {
            entity: parse_u32_field(table, "entity")?,
        }),
        "trigger_ultimate" => Ok(ModAction::TriggerUltimate {
            entity: parse_u32_field(table, "entity")?,
        }),
        "trigger_ability" => Ok(ModAction::TriggerAbility {
            entity: parse_u32_field(table, "entity")?,
            slot: parse_required_string_field(table, "slot")?,
        }),
        "spawn_bot" => {
            let hero_val = table.raw_get::<Value>("hero").map_err(map_mlua_error)?;
            let hero = match hero_val {
                Value::String(s) => s
                    .to_str()
                    .map_err(|err| ModScriptError::InvalidAction(err.to_string()))?
                    .trim()
                    .to_owned(),
                Value::Integer(guid) => format!("0x{:016X}", guid as u64),
                _ => {
                    return Err(ModScriptError::InvalidAction(String::from(
                        "spawn_bot `hero` must be a hero name string or GUID integer",
                    )));
                }
            };
            let team = parse_optional_u8_field(table, "team")?.unwrap_or(1);
            let position = parse_vec3_field(table, "position")?;
            let name = optional_string(table, "name")?;
            Ok(ModAction::SpawnBot {
                hero,
                team,
                position,
                name,
            })
        }
        "despawn_bot" => Ok(ModAction::DespawnBot {
            entity: parse_u32_field(table, "entity")?,
        }),
        "set_bot_ai" => Ok(ModAction::SetBotAi {
            entity: parse_u32_field(table, "entity")?,
            mode: parse_required_string_field(table, "mode")?,
        }),
        "spawn_projectile" => Ok(ModAction::SpawnProjectile {
            source: parse_u32_field(table, "source")?,
            origin: parse_vec3_field(table, "origin")?,
            direction: parse_vec3_field(table, "direction")?,
            speed: parse_non_negative_f64_field(table, "speed")?.clamp(1.0, 200.0),
            damage: parse_non_negative_f64_field(table, "damage")?.clamp(0.0, 2000.0),
            radius: parse_optional_non_negative_f64_field(table, "radius")?
                .unwrap_or(0.5)
                .clamp(0.05, 20.0),
            gravity: parse_optional_finite_f64_field(table, "gravity")?
                .unwrap_or(0.0)
                .clamp(-40.0, 40.0),
        }),
        "set_time_scale" => {
            let scale = parse_non_negative_f64_field(table, "scale")?.clamp(0.1, 3.0);
            Ok(ModAction::SetTimeScale { scale })
        }
        "broadcast_chat" => Ok(ModAction::BroadcastChat {
            text: parse_clipped_chat(table, "text")?,
        }),
        "send_chat" => Ok(ModAction::SendChat {
            entity: parse_u32_field(table, "entity")?,
            text: parse_clipped_chat(table, "text")?,
        }),
        "announce" => Ok(ModAction::Announce {
            text: parse_clipped_chat(table, "text")?,
        }),
        "reset_interactive_prop" => Ok(ModAction::ResetInteractiveProp {
            prop_id: parse_u32_field(table, "prop_id")?,
        }),
        "apply_prop_impulse" => Ok(ModAction::ApplyPropImpulse {
            prop_id: parse_u32_field(table, "prop_id")?,
            velocity: parse_vec3_field(table, "velocity")?,
        }),
        "set_room_rule" => {
            let key = parse_required_string_field(table, "key")?;
            let value = parse_bounded_scale_field(table, "value")?;
            Ok(ModAction::SetRoomRule { key, value })
        }
        other => Err(ModScriptError::InvalidAction(format!(
            "unknown mod action kind `{other}`"
        ))),
    }
}

pub(super) fn parse_clipped_chat(
    table: &Table,
    key: &'static str,
) -> Result<String, ModScriptError> {
    let text_val = table.raw_get::<Value>(key).map_err(map_mlua_error)?;
    let Value::String(text_str) = text_val else {
        return Err(ModScriptError::InvalidAction(format!(
            "action `{key}` must be a string"
        )));
    };
    let text = text_str
        .to_str()
        .map_err(|err| ModScriptError::InvalidAction(err.to_string()))?;
    Ok(text.chars().take(MOD_MAX_CHAT_LEN).collect())
}

pub(super) fn parse_required_string_field(
    table: &Table,
    key: &'static str,
) -> Result<String, ModScriptError> {
    let val = table.raw_get::<Value>(key).map_err(map_mlua_error)?;
    let Value::String(s) = val else {
        return Err(ModScriptError::InvalidAction(format!(
            "action field `{key}` must be a string"
        )));
    };
    let text = s
        .to_str()
        .map_err(|err| ModScriptError::InvalidAction(err.to_string()))?;
    Ok(text.trim().to_owned())
}

pub(super) fn parse_u32_field(table: &Table, key: &'static str) -> Result<u32, ModScriptError> {
    let value = table.raw_get::<Value>(key).map_err(map_mlua_error)?;
    let raw = match value {
        Value::Integer(raw) => raw,
        Value::Number(v)
            if v.is_finite() && v.fract() == 0.0 && v >= 0.0 && v <= f64::from(u32::MAX) =>
        {
            v as i64
        }
        _ => {
            return Err(ModScriptError::InvalidAction(format!(
                "action field `{key}` must be an integer"
            )));
        }
    };
    u32::try_from(raw).map_err(|_| {
        ModScriptError::InvalidAction(format!("action field `{key}` ({raw}) is out of u32 range"))
    })
}

pub(super) fn parse_optional_u8_field(
    table: &Table,
    key: &'static str,
) -> Result<Option<u8>, ModScriptError> {
    let value = table.raw_get::<Value>(key).map_err(map_mlua_error)?;
    if matches!(value, Value::Nil) {
        return Ok(None);
    }
    let raw = match value {
        Value::Integer(raw) => raw,
        Value::Number(v)
            if v.is_finite() && v.fract() == 0.0 && v >= 0.0 && v <= f64::from(u8::MAX) =>
        {
            v as i64
        }
        _ => {
            return Err(ModScriptError::InvalidAction(format!(
                "action field `{key}` must be an integer"
            )));
        }
    };
    u8::try_from(raw).map(Some).map_err(|_| {
        ModScriptError::InvalidAction(format!("action field `{key}` ({raw}) is out of u8 range"))
    })
}

pub(super) fn parse_u64_field(table: &Table, key: &'static str) -> Result<u64, ModScriptError> {
    let value = table.raw_get::<Value>(key).map_err(map_mlua_error)?;
    let raw = match value {
        Value::Integer(raw) => raw,
        Value::Number(v)
            if v.is_finite() && v.fract() == 0.0 && v >= 0.0 && v <= (i64::MAX as f64) =>
        {
            v as i64
        }
        _ => {
            return Err(ModScriptError::InvalidAction(format!(
                "action field `{key}` must be an integer"
            )));
        }
    };
    u64::try_from(raw).map_err(|_| {
        ModScriptError::InvalidAction(format!("action field `{key}` ({raw}) must be non-negative"))
    })
}

pub(super) fn parse_finite_f64_value(value: Value, key: &str) -> Result<f64, ModScriptError> {
    let num = match value {
        Value::Number(v) => v,
        Value::Integer(v) => v as f64,
        _ => {
            return Err(ModScriptError::InvalidAction(format!(
                "field `{key}` must be a number"
            )));
        }
    };
    if !num.is_finite() {
        return Err(ModScriptError::InvalidAction(format!(
            "field `{key}` ({num}) must be finite"
        )));
    }
    Ok(num)
}

pub(super) fn parse_finite_f64_field(
    table: &Table,
    key: &'static str,
) -> Result<f64, ModScriptError> {
    let value = table.raw_get::<Value>(key).map_err(map_mlua_error)?;
    parse_finite_f64_value(value, key)
}

pub(super) fn parse_optional_finite_f64_field(
    table: &Table,
    key: &'static str,
) -> Result<Option<f64>, ModScriptError> {
    let value = table.raw_get::<Value>(key).map_err(map_mlua_error)?;
    if matches!(value, Value::Nil) {
        return Ok(None);
    }
    parse_finite_f64_value(value, key).map(Some)
}

pub(super) fn parse_non_negative_f64_value(value: Value, key: &str) -> Result<f64, ModScriptError> {
    let num = parse_finite_f64_value(value, key)?;
    if num < 0.0 {
        return Err(ModScriptError::InvalidAction(format!(
            "field `{key}` ({num}) must be finite and non-negative"
        )));
    }
    Ok(num)
}

pub(super) fn parse_non_negative_f64_field(
    table: &Table,
    key: &'static str,
) -> Result<f64, ModScriptError> {
    let value = table.raw_get::<Value>(key).map_err(map_mlua_error)?;
    parse_non_negative_f64_value(value, key)
}

pub(super) fn parse_optional_non_negative_f64_field(
    table: &Table,
    key: &'static str,
) -> Result<Option<f64>, ModScriptError> {
    let value = table.raw_get::<Value>(key).map_err(map_mlua_error)?;
    if matches!(value, Value::Nil) {
        return Ok(None);
    }
    parse_non_negative_f64_value(value, key).map(Some)
}

pub(super) fn parse_bounded_scale_field(
    table: &Table,
    key: &'static str,
) -> Result<f64, ModScriptError> {
    let scale = parse_non_negative_f64_field(table, key)?;
    if scale > 10.0 {
        return Err(ModScriptError::InvalidAction(format!(
            "field `{key}` ({scale}) must be within [0.0, 10.0]"
        )));
    }
    Ok(scale)
}

pub(super) fn parse_vec3_field(
    table: &Table,
    key: &'static str,
) -> Result<[f64; 3], ModScriptError> {
    let value = table.raw_get::<Value>(key).map_err(map_mlua_error)?;
    let Value::Table(vec_tbl) = value else {
        return Err(ModScriptError::InvalidAction(format!(
            "action field `{key}` must be a 3-element array"
        )));
    };
    let mut out = [0.0; 3];
    for (idx, slot) in out.iter_mut().enumerate() {
        let entry = vec_tbl.raw_get::<Value>(idx + 1).map_err(map_mlua_error)?;
        let num = match entry {
            Value::Number(v) => v,
            Value::Integer(v) => v as f64,
            _ => {
                return Err(ModScriptError::InvalidAction(format!(
                    "action field `{key}[{}]` must be a number",
                    idx + 1
                )));
            }
        };
        if !num.is_finite() {
            return Err(ModScriptError::InvalidAction(format!(
                "action field `{key}[{}]` must be finite",
                idx + 1
            )));
        }
        *slot = num;
    }
    Ok(out)
}

pub(super) fn is_memory_error(error: &mlua::Error) -> bool {
    match error {
        mlua::Error::MemoryError(_) => true,
        mlua::Error::CallbackError {
            cause,
            traceback: _,
        }
        | mlua::Error::WithContext { cause, context: _ }
        | mlua::Error::BadArgument {
            cause,
            to: _,
            pos: _,
            name: _,
        } => is_memory_error(cause),
        _ => false,
    }
}

pub(super) fn map_mlua_error(error: mlua::Error) -> ModScriptError {
    if is_memory_error(&error) {
        return ModScriptError::MemoryLimitExceeded;
    }
    match error {
        mlua::Error::SyntaxError {
            message,
            incomplete_input: _,
        } => ModScriptError::Syntax(message),
        other => ModScriptError::Runtime(other.to_string()),
    }
}
