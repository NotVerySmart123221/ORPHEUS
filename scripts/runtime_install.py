"""Client-derived stages for scripts/runtime.py. Source builds and data caches are private."""

import gzip
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from build_runtime_state_metadata import (
    asset_categories,
    asset_textures,
    import_model_hardpoints,
    import_model_skeletons,
    write_bundle,
)
from runtime_map_records import (
    JUNKENSTEIN_MAP, JUNKENSTEIN_MODES, PVP_MODE_GUIDS, collision_members, map_headers, pvp_headers,
    write_maps_and_geometry,
)
from runtime_tools import extraction_tools, preflight_host_tools
from runtime_status import STATUS_SCRIPTS, read_status_roots, status_scripts
from runtime_validation import (
    CLIENT_MAPS, MAP_PLACEMENTS, REQUIRED_JUNKENSTEIN, missing_map_placements, stock_model_issue,
)
from runtime_voice import VOICE_CATALOGS, user_locale, voice_locales


def variant(files):
    digest = hashlib.sha256()
    for file in sorted(files):
        digest.update(file.name.encode() + b"\0")
        with file.open("rb") as stream:
            digest.update(hashlib.file_digest(stream, "sha256").digest())
    return digest.hexdigest()[:16]


def checkpoint(dest, produce):
    """Publish each completed export once; a failed process leaves the last good stage intact."""
    if dest.is_dir():
        return dest
    dest.parent.mkdir(parents=True, exist_ok=True)
    print(f"Generating {dest.name} ...", flush=True)
    with tempfile.TemporaryDirectory(dir=dest.parent, prefix=".extract-") as tmp:
        output = Path(tmp) / "result"
        produce(output)
        try:
            output.rename(dest)
        except OSError:
            if not dest.is_dir():
                raise
    return dest


def sdk_tool(project, scratch, dependencies):
    workspace = scratch / project.stem
    binary = workspace / "release" / (project.stem + ".dll")
    if not binary.exists():
        workspace.mkdir()
        for file in (project, *project.parent.glob("*.cs")):
            shutil.copyfile(file, workspace / file.name)
        subprocess.run(["dotnet", "build", str(workspace / project.name), "-c", "Release",
                        f"-p:DataToolDir={dependencies}", "--output", str(binary.parent)], check=True)
    return ["dotnet", str(binary), str(dependencies)]


def import_stock_models(graph, directory):
    points = import_model_hardpoints(graph, directory / "stock-model-anchors.json")
    bones = import_model_skeletons(graph, directory / "stock-skeletons.json")
    if issue := stock_model_issue(graph["bodies"]):
        raise ValueError(issue)
    return points, bones


def _orpheus_derive(root, game, out_dir, *only):
    override = os.environ.get("ORPHEUS_DERIVE_BIN")
    if override:
        command = [str(Path(override).resolve(strict=True))]
    else:
        release_bin = root / "target/release/orpheus_derive.exe"
        if not release_bin.is_file():
            release_bin = root / "target/release/orpheus_derive"
        if release_bin.is_file():
            command = [str(release_bin)]
        else:
            command = ["cargo", "run", "--locked", "--quiet", "-p", "orpheus-assets", "--bin", "orpheus_derive", "--"]
    args = [*command, str(game), str(out_dir)]
    if only:
        args.extend(["--only", ",".join(only)])
    subprocess.run(args, cwd=root, check=True)


def generate(game, cache, raw, view, scratch, mode, tags, anchors, need_rules, projectiles, statuses, junkenstein=False, wheel_assets=False, possessables=False):
    from runtime import ENRICHED_CATALOGS, GRAPH, ROOT, VERSION, link_input

    require_cargo = not (os.environ.get("ORPHEUS_SERVER_BIN") and os.environ.get("ORPHEUS_PACKER_BIN"))
    preflight_host_tools(require_cargo=require_cargo)
    # Allow net6.0 DataTool.exe to roll forward seamlessly to the installed .NET 8+ runtime
    # when .NET 6 runtime is absent (when .NET 6 is installed, Major still prefers 6.x).
    os.environ.setdefault("DOTNET_ROLL_FORWARD", "Major")

    reference, owlib, tool = extraction_tools(cache / "tools")
    sys.path[:0] = [str(reference), str(reference / "src"), str(reference / "tools")]
    from ow174.game.content import PRACTICE_RANGE
    from ow174.paths import CLIENT_CATALOGS
    from tools import (
        extract_game_graphs,
        extract_game_maps,
        extract_map_world,
        extract_pve_npcs,
        prepare_client_gameplay as gameplay,
        prepare_junkenstein_runtime,
    )
    from tools.prepare_client_catalogs import run_data_tool

    selected = {PRACTICE_RANGE.map_guid, JUNKENSTEIN_MAP}
    data = view / "data"
    rust_tables = {"arcade_cards_174.json", "game_heroes_174.json", "game_stats_174.json"}
    core = set(gameplay.XML_TYPES) - {GRAPH, "game_queues_174.json", *rust_tables}
    missing_core = {name for name in core if not (data / name).is_file()}
    need_queues = not (data / "game_queues_174.json").is_file()
    need_resource_keys = not (data / "resource_keys_174.json").is_file()
    need_schemas = (
        not (data / "schemas_174.json").is_file()
        or not (data / "game_schemas_174.json").is_file()
        or not (data / "lobby_state_blob.key").is_file()
    )
    geo_names = ("game_maps_174.json", "collision_keys_174.json", "collision_props_174.json")
    need_junkenstein_files = any(not (view / name).is_file() for name in REQUIRED_JUNKENSTEIN)

    def use(file):
        dest = data / file.name
        if not dest.is_file():
            link_input(file, dest)

    if need_schemas:
        pe_client = checkpoint(raw / "pe-client-v3", lambda out: _orpheus_derive(ROOT, game, out, "client"))
        for name in ("schemas_174.json", "game_schemas_174.json", "lobby_state_blob.key"):
            use(pe_client / "data" / name)
        derived_bnet = pe_client / "bnet/descriptors.pb"
        if derived_bnet.is_file() and not (view / "bnet/descriptors.pb").is_file():
            link_input(derived_bnet, view / "bnet/descriptors.pb")

    if not all((data / name).is_file() for name in CLIENT_CATALOGS):
        catalogs = checkpoint(raw / "lists-v1", lambda out: _orpheus_derive(ROOT, game, out, "lists"))
        for name in CLIENT_CATALOGS:
            use(catalogs / "data" / name)

    partial_maps = (view / MAP_PLACEMENTS).is_file() and bool(
        missing_map_placements(view / CLIENT_MAPS, view / MAP_PLACEMENTS)
    )
    need_geo = partial_maps or any(not (data / name).is_file() for name in geo_names)

    if any(not (data / name).is_file() for name in VOICE_CATALOGS):
        text, speech = voice_locales(game, VERSION, user_locale())
        voice = checkpoint(raw / f"voice-rust-v1-{text}-{speech}", lambda out: _orpheus_derive(ROOT, game, out, "voice"))
        for name in VOICE_CATALOGS:
            use(voice / "data" / name)

    # Share STU exports between the map, gameplay, and Junkenstein world stages.
    xml = raw / "xml-guid-v1"
    families = {family for name in missing_core for family in gameplay.XML_TYPES[name]}
    if need_geo or need_junkenstein_files:
        families.update(("003", "09F", "0C5"))
    if need_geo:
        families.add("01B")
    if need_junkenstein_files or not junkenstein:
        families.update(("003", "01B", "075"))
    if not mode:
        families.update((*gameplay.XML_TYPES[GRAPH], "0C5"))
    if not tags or not projectiles or not statuses or not possessables:
        families.add("003")
    if not projectiles or not statuses or not possessables:
        families.add("01B")
    if need_rules or not (data / "retail_templates.json").is_file():
        families.add("075")
    if need_rules:
        families.update(("0C5", "0C6"))
    if need_queues:
        families.update(gameplay.XML_TYPES["game_queues_174.json"])

    def export_xml(out, kind):
        helper = sdk_tool(ROOT / "scripts/tools/stu_xml/StuXml.csproj", scratch, tool.parent)
        subprocess.run([*helper, str(game), kind, str(out)], check=True)
        if not any(out.glob("*.xml")):
            raise ValueError(f"DataTool returned no {kind} XML records")

    for family in sorted(families):
        checkpoint(xml / family, lambda out, kind=family: export_xml(out, kind))

    if not (data / STATUS_SCRIPTS).is_file():
        st_dir = checkpoint(raw / "status-scripts-v2", lambda out: _orpheus_derive(ROOT, game, out, "status_scripts"))
        use(st_dir / "data" / STATUS_SCRIPTS)

    if need_resource_keys:
        rk_dir = checkpoint(raw / "resource-keys-v3", lambda out: _orpheus_derive(ROOT, game, out, "resource_keys"))
        use(rk_dir / "data/resource_keys_174.json")

    if any(not (data / name).is_file() for name in rust_tables):
        rt_dir = checkpoint(
            raw / "gameplay-tables-v1",
            lambda out: _orpheus_derive(ROOT, game, out, "arcade_cards", "heroes"),
        )
        for name in rust_tables:
            use(rt_dir / "data" / name)

    map_06c9 = None
    map_graph_roots = []
    collision_maps = set(selected)
    if need_geo or need_junkenstein_files:
        map_project = ROOT / "scripts/tools/map_entities/MapEntities.csproj"
        map_schema = variant([map_project, *map_project.parent.glob("*.cs")])
        headers = map_headers(extract_game_maps, xml)
        targets = headers if need_geo else {JUNKENSTEIN_MAP: headers[JUNKENSTEIN_MAP]}
        map_list = scratch / "map-headers.txt"
        map_list.write_text(
            "".join(f"{row['map']:X}:{row['index']:X}\n" for row in targets.values()), encoding="ascii",
        )

        def export_maps(out):
            helper = sdk_tool(map_project, scratch, tool.parent)
            subprocess.run([*helper, str(game), f"@{map_list}", str(out)], check=True)
        exported = checkpoint(raw / f"map-placements-{map_schema}-{variant([map_list])}", export_maps)
        exports = {guid: exported / f"{row['map']:04X}" for guid, row in targets.items()}
        map_06c9 = exports[JUNKENSTEIN_MAP]

    if need_geo:
        selected.update(pvp_headers(extract_game_maps, xml))
        collision_maps.update(headers)
        record_project = ROOT / "scripts/tools/casc_records/CascRecords.csproj"
        def geometry(out):
            helper = sdk_tool(record_project, scratch, tool.parent)
            write_maps_and_geometry(
                game, VERSION, collision_maps, helper, xml, data / "extracted_maps.json", map_06c9, out,
                map_0688_dir=exports[PRACTICE_RANGE.map_guid], map_exports=exports,
            )
        geometry_sources = [
            Path(__file__).with_name("runtime_map_records.py"),
            Path(__file__).with_name("runtime_room_bindings.py"),
            map_list, data / "extracted_maps.json", record_project, *record_project.parent.glob("*.cs"),
        ]
        geo = checkpoint(raw / f"server-map-geometry-{map_schema}-{variant(geometry_sources)}", geometry)
        map_graph_roots = json.loads((geo / "map-graph-roots.json").read_text(encoding="utf-8"))
        if partial_maps:
            supplied = view / MAP_PLACEMENTS
            combined = json.loads((geo / supplied.name).read_text(encoding="utf-8"))
            combined.update({
                guid: row for guid, row in json.loads(supplied.read_text(encoding="utf-8")).items()
                if isinstance(row, dict) and isinstance(row.get("placeables"), list)
            })
            supplied.unlink()
            supplied.write_text(json.dumps(combined, ensure_ascii=False) + "\n", encoding="utf-8")
        for name in geo_names[1:]:
            (data / name).unlink(missing_ok=True)
        for name in geo_names:
            use(geo / name)

    caches = [view / name for name in collision_members(collision_maps)]
    if need_geo:
        for cache_file in caches:
            cache_file.unlink(missing_ok=True)
    if any(not file.is_file() for file in caches):
        inputs = {f"data/{name}": data / name for name in geo_names}
        def collision(out):
            workspace = out.parent / "map-runtime"
            for name, file in inputs.items():
                link_input(file, workspace / name)
            env = {**os.environ, "PYTHONPATH": str(reference / "src"),
                   "ORPHEUS_RUNTIME_DIR": str(workspace)}
            command = [sys.executable, "-B", str(reference / "tools/build_collision.py"),
                       *(f"{guid & 0xFFFFFFFF:04X}" for guid in sorted(collision_maps)), "--game", str(game)]
            for flags in ([], ["--ray-geometry"]):
                subprocess.run(command + flags, env=env, check=True)
            sys.path.insert(0, str(reference / "src"))
            from ow174.game import collision as col_mod, props as props_mod
            from ow174.game.casc import Storage as CascStorage
            import struct as _struct
            pdata = json.loads((workspace / "data/collision_props_174.json").read_text(encoding="utf-8"))
            storage = CascStorage(game)
            for col_file in (workspace / "collision").glob("*.col"):
                is_ray = col_file.name.endswith(".rays.col")
                category = col_mod.ALL_CATEGORIES if is_ray else col_mod.MOVER
                map_hex = col_file.name.split(".")[0]
                map_guid = 0x0800000000000000 | int(map_hex, 16)
                blob = col_file.read_bytes()
                header = col_mod.unpack(blob)[0]
                payload_offset = 16 + _struct.unpack_from("<I", blob, 12)[0]
                placement_rec = pdata["maps"].get(f"0x{map_guid:016X}")
                if placement_rec is None:
                    continue
                placed = props_mod.placements(storage.read_record(placement_rec))
                seen_models: dict[str, int] = {}
                breakable_map: dict[str, list[int]] = {}
                for def_guid, _, _, _, _ in placed:
                    mkey = pdata["defs"].get(f"0x{def_guid:016X}")
                    if mkey is None or mkey in seen_models:
                        continue
                    mbytes = storage.read_record(pdata["models"][mkey])
                    shapes = props_mod.model_shapes(mbytes, category)
                    if not shapes:
                        continue
                    midx = len(seen_models)
                    seen_models[mkey] = midx
                    slots = []
                    slot = 0
                    for stu, wrapper, shape, holder, _ in props_mod._model_shape_descriptors(mbytes):
                        if not props_mod.static_part(stu, wrapper, holder):
                            continue
                        if props_mod._shape_geometry(stu, shape, holder, category) is None:
                            continue
                        if props_mod._byte(stu, stu.fields[wrapper], props_mod.MOTION, 0) == 2:
                            slots.append(slot)
                        slot += 1
                    if slots:
                        breakable_map[str(midx)] = slots
                if breakable_map:
                    header["breakable_model_shapes"] = breakable_map
                    text = json.dumps(header, sort_keys=True).encode()
                    col_file.write_bytes(col_mod.MAGIC + _struct.pack("<II", col_mod.VERSION, len(text)) + text + blob[payload_offset:])
            (workspace / "collision").rename(out)
        local = checkpoint(raw / f"collision-v6-{variant(inputs.values())}", collision)
        for file in caches:
            if not file.is_file():
                link_input(local / file.name, file)

    if need_junkenstein_files:
        def export_junkenstein(out):
            out.mkdir(parents=True)
            enums = extract_game_graphs.EnumTables(owlib / "TankLib/STU/Types")
            npcs = extract_pve_npcs.extract(
                xml, enums, ["1=175=Zomnic", "2=176=Shock-Tire", "3=177=Zombardier"]
            )
            (out / "junkenstein-npcs.json").write_text(
                json.dumps(npcs, indent=2) + "\n", encoding="utf-8"
            )
            chunk = next((map_06c9 / "raw").glob("000B*06C9.0BC"), None)
            if chunk is None:
                raise ValueError("Missing 000B000006C9.0BC entity chunk in map-06C9 export")
            world_types = extract_map_world.WorldTypes(owlib / "TankLib/STU/Types")
            world = extract_map_world.collect(
                0x6C9, map_06c9 / "entities_world.xml", chunk, xml / "003", world_types
            )
            (out / "junkenstein-map-world.json").write_text(
                json.dumps(world, ensure_ascii=False, separators=(",", ":")), encoding="utf-8"
            )
            print(
                f"Prepared Junkenstein PvE data ({len(npcs['definitions'])} NPCs, "
                f"{len(world['entities'])} map entities).",
                flush=True,
            )
        j_out = checkpoint(raw / "junkenstein-v1", export_junkenstein)
        for rel in REQUIRED_JUNKENSTEIN:
            target = view / rel
            if not target.is_file():
                link_input(j_out / Path(rel).name, target)

    def strings(out):
        out.mkdir()
        run_data_tool(tool, game, "dump-strings", "--json", f"--out={out / 'strings_enUS.json'}", "--language=enUS")
        if not (out / "strings_enUS.json").is_file():
            raise ValueError("DataTool did not export the requested English string catalog")

    if need_queues:
        checkpoint(xml / "07C", strings)
    if missing_core:
        paths = {p.name: p for p in data.iterdir()}
        for name in core:
            paths.setdefault(name, data / name)
        dependency_names = {"collision_props_174.json", "extracted_heroes.json",
                            "ai_spawners_174.json", "game_heroes_174.json"}
        inputs = [data / name for name in dependency_names - missing_core if (data / name).is_file()]
        stage = hashlib.sha256(",".join(sorted(missing_core)).encode()).hexdigest()[:8]
        output = checkpoint(raw / f"tables-{stage}-{variant(inputs)}", lambda out:
                            gameplay.prepare_gameplay(xml, owlib, out, paths, missing_core, game=game, maps=selected))
        for name in missing_core:
            use(output / name)
    enriched = None
    if not wheel_assets or any(not (data / name).is_file() for name in ENRICHED_CATALOGS):
        text, speech = voice_locales(game, VERSION, user_locale())
        project = ROOT / "scripts/tools/enriched_catalog/EnrichedCatalog.csproj"
        movers_file = data / "game_movers_174.json"
        map_defaults = ROOT / "rust/src/map_environment_defaults.json"
        def export_enriched(out):
            helper = sdk_tool(project, scratch, tool.parent)
            subprocess.run(
                [*helper, str(game), text, speech, str(movers_file), str(map_defaults), str(out)],
                check=True,
            )
        schema = variant([project, *project.parent.glob("*.cs"), movers_file, map_defaults])
        enriched = checkpoint(raw / f"enriched-{text}-{speech}-{schema}", export_enriched)
        for name in ENRICHED_CATALOGS:
            if not (data / name).is_file():
                use(enriched / name)
    if not (data / "retail_templates.json").is_file():
        if not (data / "extracted_maps.json").is_file():
            raise ValueError("Cannot synthesize lobby templates without data/extracted_maps.json")
        from runtime_lobby_templates import write_lobby_templates
        count = write_lobby_templates(
            data / "schemas_174.json",
            data,
            data / "retail_templates.json",
            xml_075=xml / "075",
        )
        print(f"Synthesized {count} clean-room lobby template messages.", flush=True)
    if need_queues:
        paths = {p.name: p for p in data.iterdir()}
        paths.setdefault("game_queues_174.json", data / "game_queues_174.json")
        queue_deps = [
            data / name
            for name in ("collision_props_174.json", "extracted_heroes.json", "retail_templates.json")
            if (data / name).is_file()
        ]
        q_stage = hashlib.sha256(b"game_queues_174.json").hexdigest()[:8]
        q_out = checkpoint(raw / f"tables-{q_stage}-{variant(queue_deps)}", lambda out:
                           gameplay.prepare_gameplay(xml, owlib, out, paths, {"game_queues_174.json"}, game=game, maps=selected))
        use(q_out / "game_queues_174.json")

    args = []
    if need_rules:
        from runtime_rulesets import collect_rulesets
        mode_guids = [
            f"0x{PRACTICE_RANGE.mode_guid:016X}",
            *(f"0x{m:016X}" for m in JUNKENSTEIN_MODES),
            *(f"0x{guid:016X}" for guid in PVP_MODE_GUIDS),
        ]
        profiles = collect_rulesets(xml, data / "game_heroes_174.json", mode_guids)
        (scratch / "mode-rulesets.json").write_text(json.dumps(profiles, allow_nan=False), encoding="utf-8")
    if not tags or not possessables:
        args.extend(["--target-tags-xml", xml / "003"])
    stored = data / GRAPH
    if not mode:
        if stored.exists():
            raise ValueError(f"The supplied {GRAPH} lacks mode data. Use an inputs directory without this partial graph to regenerate it.")
        def export_graph(out):
            out.mkdir()
            graphs = extract_game_graphs.collect(
                xml, extract_game_graphs.EnumTables(owlib / "TankLib/STU/Types"),
                mode_xml=xml / "0C5", hero_table=data / "game_heroes_174.json",
                ai_spawners=data / "ai_spawners_174.json", selected_maps=selected)
            unavailable = xml / "01B/unreadable.txt"
            if unavailable.is_file():
                names = unavailable.read_text(encoding="utf-8-sig").splitlines()
                failed = {int(name.split(".")[0], 16) for name in names if name.strip()}
                required = sorted(failed.intersection(graphs["missing"]))
                if required:
                    raise ValueError("DataTool could not decode referenced graphs: " +
                                     ", ".join(f"{index:012X}.01B" for index in required))
            extract_game_graphs.write_bundle(out / GRAPH, graphs)
        sources = [data / "game_heroes_174.json", data / "ai_spawners_174.json"]
        exported = checkpoint(raw / f"graphs-guid-v1-{variant(sources)}", export_graph)
        use(exported / GRAPH)
    update_graphs = bool(map_graph_roots) or not (
        anchors and projectiles and statuses and junkenstein and wheel_assets and possessables
    )
    if update_graphs:
        with gzip.open(stored, "rt", encoding="utf-8") as stream:
            graph = json.load(stream)
    if map_graph_roots or not (projectiles and statuses and junkenstein and possessables):
        from runtime_graph_closure import import_graph_dependencies
        from runtime_possessables import import_possessable_entities, import_possessable_movers
        from runtime_projectiles import import_persistent_entities
        enums = extract_game_graphs.EnumTables(owlib / "TankLib/STU/Types")
        added = set()
        if map_graph_roots:
            known = {row["index"] for row in graph["graphs"]}
            rows = import_graph_dependencies(map_graph_roots, xml / "01B", enums, extract_game_graphs, known, {})
            graph["graphs"] = sorted([*graph["graphs"], *rows], key=lambda row: row["index"])
            added.update(row["index"] for row in rows)
            print(f"Resolved {len(map_graph_roots)} placed objective and room StateScript roots.", flush=True)
        if not statuses:
            practice_roots = {0x0D62, 0x01CE, 0x0216, 0x0217, 0x0046, 0x265F, 0x298B, 0x26F8}
            roots = sorted(set(read_status_roots(data / STATUS_SCRIPTS)) | practice_roots)
            known = {row["index"] for row in graph["graphs"]}
            edges = {}
            rows = import_graph_dependencies(roots, xml / "01B", enums, extract_game_graphs, known, edges)
            graph["status_graph_dependencies"] = edges
            graph["graphs"] = sorted([*graph["graphs"], *rows], key=lambda row: row["index"])
            added.update(row["index"] for row in rows)
            graph["missing"] = sorted(set(graph.get("missing", [])) - added)
            print(f"Resolved {len(roots)} status roots and {len(edges)} reachable StateScript graphs.", flush=True)
        if not possessables or added:
            possessable_added = import_possessable_entities(graph, xml / "003", enums, extract_game_graphs)
            added.update(possessable_added)
            added_movers = import_possessable_movers(data / "game_movers_174.json", graph, xml / "003")
            if possessable_added or added_movers:
                print(
                    f"Imported possessable entities ({len(possessable_added)} graphs, {added_movers} movers).",
                    flush=True,
                )
        # A newly imported status or possessable graph can introduce another persistent projectile.
        added.update(import_persistent_entities(graph, xml / "003", enums, extract_game_graphs))
        if not junkenstein:
            graph = prepare_junkenstein_runtime.prepare(graph, xml, enums)
            added.update(graph["junkenstein"]["added_graphs"])
            print(
                f"Prepared Junkenstein graph overlay ({len(graph['junkenstein']['pairs'])} enemy pairs, "
                f"{len(graph['junkenstein']['added_graphs'])} additional graphs).",
                flush=True,
            )
        if mode and added:
            groups = scratch / "additional-state-groups"
            groups.mkdir()
            for index in sorted(added):
                name = f"{index:012X}.01B.xml"
                link_input(xml / "01B" / name, groups / name)
            args.extend(["--state-groups-xml", groups])
        print(f"Imported {len(graph['persistent_projectiles'])} persistent projectile definitions "
              f"and {len(added)} additional StateScript graphs.", flush=True)
    if not mode:
        args.extend(["--state-groups-xml", xml / "01B"])
    if not anchors:
        hero_table = data / "game_heroes_174.json"
        def export_models(out):
            helper = sdk_tool(ROOT / "scripts/tools/model_anchors/ModelAnchors.csproj", scratch, tool.parent)
            subprocess.run([*helper, str(game), str(hero_table), str(out)], check=True)
        models = checkpoint(raw / f"models-{variant([hero_table])}", export_models)
        count, bones = import_stock_models(graph, models)
        print(f"Imported {count} attachment positions and {bones} reference bone transforms.", flush=True)
    if not wheel_assets:
        graph["asset_categories"] = asset_categories(enriched / "asset_categories_174.json")
        graph["asset_textures"] = asset_textures(enriched / "asset_textures_174.json")
        print(
            f"Imported wheel metadata ({len(graph['asset_categories'])} action categories, "
            f"{len(graph['asset_textures'])} action textures).",
            flush=True,
        )
    if update_graphs:
        output = scratch / GRAPH
        write_bundle(output, graph)
        args.extend(["--game-graphs", output])
    if update_graphs or not (data / "statescript_codecs_174.json").is_file():
        from runtime_statescript_codecs import write_statescript_codecs
        codecs_path = data / "statescript_codecs_174.json"
        codecs_path.unlink(missing_ok=True)
        active_graph = (scratch / GRAPH) if (scratch / GRAPH).is_file() else stored
        count = write_statescript_codecs(
            codecs_path,
            graph_bundle=active_graph,
            owlib_types=owlib / "TankLib/STU/Types",
        )
        print(f"Generated StateScript codec table ({count} state classes).", flush=True)
    return args
