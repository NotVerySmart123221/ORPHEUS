"""Export server map placements and collision records from a local 104319 installation."""

from functools import cache
import json
from pathlib import Path
import shutil
import subprocess
from xml.etree import ElementTree as ET

from runtime_room_bindings import attach_room_scripts, definition_bindings
from runtime_voice import user_locale, voice_locales

JUNKENSTEIN_MAP = 0x08000000000006C9
JUNKENSTEIN_MODES = (0x0230000000000003, 0x023000000000002A)
PVP_MODES = {0x14: "assault", 0x15: "escort", 0x16: "hybrid", 0x17: "control"}
PVP_MODE_GUIDS = tuple(0x0230000000000000 | mode for mode in PVP_MODES)


def map_headers(game_maps, xml):
    headers = {
        0x0800000000000000 | row["map"]: row
        for row in game_maps.headers(xml)
        if row.get("map") and row["modes"]
    }
    if not headers:
        raise ValueError("No retail map headers with authored modes")
    return headers


def pvp_headers(game_maps, xml):
    headers = {
        guid: row
        for guid, row in map_headers(game_maps, xml).items()
        if not PVP_MODES.keys().isdisjoint(row["modes"])
        and "lobbymaps" not in row.get("path", "").lower().split("\\")
    }
    missing = PVP_MODES.keys() - {mode for row in headers.values() for mode in row["modes"]}
    if missing:
        raise ValueError("No playable map headers for " + ", ".join(PVP_MODES[mode] for mode in sorted(missing)))
    return headers


def collision_members(map_guids):
    return tuple(f"collision/{guid & 0xFFFFFFFF:04X}{suffix}"
                 for guid in sorted(map_guids) for suffix in (".col", ".rays.col"))


def _guid_list(guids) -> str:
    return ",".join(f"0x{guid:016X}" for guid in guids)


def _guid_file(path, guids) -> str:
    path.write_text("".join(f"0x{guid:016X}\n" for guid in sorted(guids)), encoding="ascii")
    return str(path)


def _export_records(
    helper: list[str],
    game: Path,
    locales: tuple[str, str],
    catalog_path: Path,
    selector_flag: str,
    selector_value: str,
    *,
    include_root_models: bool = False,
    map_chunks: bool = False,
) -> dict[int, dict]:
    from ow174.game.casc import RecordCatalog

    command = [
        *helper,
        str(game),
        locales[0],
        locales[1],
        selector_flag,
        selector_value,
        "--out",
        str(catalog_path),
    ]
    if include_root_models:
        command.append("--include-root-models")
    subprocess.run(command, check=True, timeout=300)
    return RecordCatalog.load(catalog_path, collision_chunks=map_chunks).records


def _practice_room_placeables(
    game_maps, header: dict, raw: Path, ents: Path
) -> tuple[list[dict], list[int], dict | None]:
    base, entities = game_maps.read_map(raw, header["map"])
    stus = game_maps.instance_data(ents, header["index"])
    out = []
    scene_placeables = []
    console = None
    for number, (entity, data) in enumerate(zip(entities, stus, strict=True)):
        if entity["client_id"] != 0:
            continue
        graphs = game_maps.graph_vars(data)
        definition = entity["definition"] & 0xFFFFFFFF
        flat = base + number
        if definition == 0x0516:
            scene_placeables.append(flat)
        elif definition == 0x3963 and console is None:
            pos = entity.get("position") or [0.0, 0.0, 0.0]
            console = {"placeable": flat, "position": [float(v) for v in pos]}
        if definition in (0x1307, 0x130C, 0x1225):
            out.append(
                {
                    "placeable": flat,
                    "kind": "restricted_sign",
                    "rooms": [[0, 0]],
                    "viewers": [0],
                }
            )
        elif game_maps.ROOM_VISIBILITY_GRAPH in graphs:
            out.append({"placeable": flat, "kind": "overlay", "rooms": [[0, 0]], "viewers": [0]})
        elif game_maps.ROOM_BARRIER_GRAPH in graphs:
            out.append({"placeable": flat, "kind": "barrier", "rooms": [[0, 0]]})
        elif game_maps.SPAWN_DOOR_GRAPH in graphs:
            out.append({"placeable": flat, "kind": "door", "rooms": [[0, 0]]})
    return out, scene_placeables, console


def _objective_placement_graphs(game_maps, definitions, entry, base, entities, instances):
    placements = {
        row["placeable"]
        for field, rows in entry.items()
        if field == "objectives" or field.endswith(("_room_placeables", "_rail"))
        for row in rows
        if row.get("placeable") is not None
    }
    roots = set()
    for placement in placements:
        offset = placement - base
        definition = entities[offset]["definition"] & 0xFFFFFFFFFFFF
        roots.update(definition_bindings(definitions, definition))
        roots.update(game_maps.graph_vars(instances[offset]))
    return roots


def _pvp_catalog(game_maps, headers, exports, defs, mode_ids, english, xml, model_dir, read_models):
    @cache
    def model_ref(definition):
        path = xml / "003" / f"{definition:012X}.003.xml"
        if not path.is_file():
            return None
        root = ET.parse(path).getroot()
        return next((game_maps.ref_index(ref.get("GUID"))
                     for component in root.iter("STUModelComponent")
                     for ref in component if ref.get(game_maps.NS + "name") == "m_model"
                     and ref.get("GUID", "").endswith(".00C")), None)

    previews, models = {}, {}
    for guid, header in headers.items():
        raw, ents = exports[guid] / "raw", exports[guid] / "ents"
        preview = game_maps.build_map(header, raw, ents, defs, mode_ids)
        base, entities = game_maps.read_map(raw, header["map"])
        previews[guid] = (base, entities)
        rooms = (row for mode in PVP_MODES.values() for row in preview.get(f"{mode}_room_placeables", ()))
        carts = (row for row in preview["objectives"] if row["kind"] == "payload")
        for row in (*rooms, *carts):
            definition = entities[row["placeable"] - base]["definition"] & 0xFFFFFFFF
            if (model := model_ref(definition)) is not None:
                models[definition] = model

    model_dir.mkdir()
    for model, content in read_models(set(models.values())):
        (model_dir / f"{model:012X}.00C").write_bytes(content)
    catalog = {}
    graph_roots = set()
    for guid, header in headers.items():
        raw, ents = exports[guid] / "raw", exports[guid] / "ents"
        base, entities = previews[guid]
        entry = game_maps.build_map(header, raw, ents, defs, mode_ids, models=models, model_path=model_dir)
        modes = [PVP_MODES[mode] for mode in header["modes"] if mode in PVP_MODES]
        instances = game_maps.instance_data(ents, header["index"])
        graph_roots.update(_objective_placement_graphs(game_maps, xml / "003", entry, base, entities, instances))
        for mode in modes:
            scene = f"{mode}_scene_placeables"
            entry[scene] = [n for n in entry[scene]
                            if model_ref(entities[n - base]["definition"] & 0xFFFFFFFF) is not None]
            if mode in ("escort", "hybrid"):
                if not entry.get(f"{mode}_rail"):
                    raise ValueError(f"Map {guid:#018x} has no {mode} payload route")
                attach_room_scripts(xml / "003", entry.get(f"{mode}_room_placeables", ()),
                                    base, entities, instances, game_maps.target_tags)
        catalog[f"0x{guid:016X}"] = {
            "name": game_maps.map_name(header, english), "state": header["state"], **entry,
        }
    shutil.rmtree(model_dir)
    return catalog, graph_roots


def write_maps_and_geometry(
    game: Path,
    version: str,
    selected: set[int],
    helper: list[str],
    xml: Path,
    extracted_maps_path: Path,
    map_06c9_dir: Path,
    out: Path,
    map_0688_dir: Path | None = None,
    map_exports: dict[int, Path] | None = None,
) -> None:
    """Write map, collision key, and prop catalogs for the selected maps."""
    from ow174.game import props
    from ow174.game.casc import Storage
    from ow174.game.collision import chunk_guid
    from ow174.game.content import PRACTICE_RANGE
    from tools import extract_game_maps as game_maps, prepare_map_data as maps

    out.mkdir(parents=True, exist_ok=True)

    # 1. Build game_maps_174.json covering Practice Range (0688) and Junkenstein (06C9).
    practice_tmp = out / "_practice_map.json"
    maps.write_practice_map(practice_tmp)
    combined_maps = json.loads(practice_tmp.read_text(encoding="utf-8"))
    practice_tmp.unlink()

    defs, models = game_maps.components(xml)
    mode_ids = game_maps.modes(xml)
    english = json.loads(extracted_maps_path.read_text(encoding="utf-8"))
    if map_0688_dir is not None:
        p_header = next(
            (h for h in game_maps.headers(xml) if h.get("map") == (PRACTICE_RANGE.map_guid & 0xFFFFFFFF)),
            None,
        )
        if p_header is not None:
            p_entry = {"name": game_maps.map_name(p_header, english), "state": p_header["state"]}
            p_entry.update(
                game_maps.build_map(
                    p_header,
                    map_0688_dir / "raw",
                    map_0688_dir / "ents",
                    defs,
                    mode_ids,
                    models=models,
                )
            )
            if not p_entry.get("spawns"):
                p_entry["spawns"] = combined_maps[f"0x{PRACTICE_RANGE.map_guid:016X}"]["spawns"]
            room_placeables, scene_placeables, target_console = _practice_room_placeables(
                game_maps, p_header, map_0688_dir / "raw", map_0688_dir / "ents"
            )
            if room_placeables:
                p_entry["practice_room_placeables"] = room_placeables
            if scene_placeables:
                p_entry["practice_scene_placeables"] = scene_placeables
            if target_console is not None:
                p_entry["hero_target_console"] = target_console
            combined_maps[f"0x{PRACTICE_RANGE.map_guid:016X}"] = p_entry
    j_header = next(
        (h for h in game_maps.headers(xml) if h.get("map") == (JUNKENSTEIN_MAP & 0xFFFFFFFF)),
        None,
    )
    if j_header is None:
        raise ValueError("Missing 09F map header for Junkenstein (06C9)")
    j_entry = {"name": game_maps.map_name(j_header, english), "state": j_header["state"]}
    j_entry.update(
        game_maps.build_map(
            j_header,
            map_06c9_dir / "raw",
            map_06c9_dir / "ents",
            defs,
            mode_ids,
            models=models,
        )
    )
    if not j_entry.get("spawns"):
        base, entities = game_maps.read_map(map_06c9_dir / "raw", j_header["map"])
        stus = game_maps.instance_data(map_06c9_dir / "ents", j_header["index"])
        pve_spawns = []
        for number, (entity, data) in enumerate(zip(entities, stus, strict=True)):
            tags = game_maps.target_tags(data)
            if 0x0310 not in tags:
                continue
            pve_spawns.append({
                "team": 0,
                "position": [game_maps.f32(v) for v in entity["position"]],
                "yaw": game_maps.yaw(entity["rotation"]),
                "placeable": base + number,
                "entity_index": number,
                "rotation": [game_maps.f32(v) for v in entity["rotation"]],
                "tags": [game_maps.hex_guid(game_maps.guid(t, 0x6C)) for t in tags],
                "teams": game_maps.spawn_teams(data),
            })
        if not pve_spawns:
            raise ValueError("No defender spawn points (tag 0310) found for Junkenstein (06C9)")
        j_entry["spawns"] = pve_spawns
    combined_maps[f"0x{JUNKENSTEIN_MAP:016X}"] = j_entry
    locales = voice_locales(game, version, user_locale())
    storage = Storage(game)
    if map_exports is not None:
        headers = pvp_headers(game_maps, xml)
        model_dir = out / "model-physics"
        def read_models(models):
            if not models:
                return
            requested = {model: game_maps.guid(model, 0x0C) for model in sorted(models)}
            records = _export_records(helper, game, locales, model_dir / "records.json", "--asset-guids",
                                      _guid_list(requested.values()))
            for model, guid in requested.items():
                if guid not in records:
                    raise ValueError(f"Missing map model {guid:#018x} in local export")
                yield model, storage.read_record(records[guid])
        objective_maps, graph_roots = _pvp_catalog(
            game_maps, headers, map_exports, defs, mode_ids, english, xml, model_dir, read_models,
        )
        combined_maps.update(objective_maps)
        (out / "map-graph-roots.json").write_text(json.dumps(sorted(graph_roots)), encoding="utf-8")
        for guid, header in map_headers(game_maps, xml).items():
            key = game_maps.hex_guid(guid)
            if key in combined_maps:
                continue
            folder = map_exports[guid]
            combined_maps[key] = {
                "name": game_maps.map_name(header, english), "state": header["state"],
                **game_maps.build_map(header, folder / "raw", folder / "ents", defs, mode_ids),
            }
        print(f"Prepared placements for {len(combined_maps)} retail maps with authored modes.", flush=True)
    (out / "game_maps_174.json").write_text(
        json.dumps(combined_maps, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
        newline="\n",
    )

    # 2. Export collision chunks (0x11) and entity chunks (0x0B) for all selected maps in one pass.
    chunks = {map_guid: chunk_guid(map_guid) for map_guid in sorted(selected)}
    entity_chunks = {
        map_guid: 0x0DD0000B00000000 | (map_guid & 0xFFFFFFFF)
        for map_guid in sorted(selected)
    }
    chunk_guids = sorted({*chunks.values(), *entity_chunks.values()})
    chunk_records = _export_records(
        helper,
        game,
        locales,
        out / "collision-records.json",
        "--map-chunks-file",
        _guid_file(out / "collision-chunk-guids.txt", chunk_guids),
        map_chunks=True,
    )
    if not set(chunks.values()).issubset(chunk_records.keys()):
        raise ValueError("The local collision index does not cover the selected map chunks")
    if not set(entity_chunks.values()).issubset(chunk_records.keys()):
        raise ValueError("The local export is missing entity chunks for the selected maps")

    collision_keys = {f"0x{map_guid:016X}": chunk_records[guid] for map_guid, guid in chunks.items()}
    (out / "collision_keys_174.json").write_text(
        json.dumps(collision_keys, indent=2) + "\n",
        encoding="utf-8",
        newline="\n",
    )

    # 3. Collect movement-blocking prop definitions across the selected maps.
    map_placements = {}
    definitions = set()
    for map_guid, ent_guid in entity_chunks.items():
        placement = chunk_records[ent_guid]
        map_placements[f"0x{map_guid:016X}"] = placement
        placed = props.placements(storage.read_record(placement))
        if map_guid == PRACTICE_RANGE.map_guid and any(identifier for _, identifier, *_ in placed):
            raise ValueError("Expected the Practice Range's unfiltered client placements")
        for definition, *_ in placed:
            if definition >> 48 == 0x0400:
                definitions.add(definition)
    sorted_defs = sorted(definitions)
    if not sorted_defs:
        raise ValueError("The local map export contains no prop definitions")

    guids_file = out / "map-prop-guids.txt"
    guids_file.write_text("\n".join(f"0x{guid:016X}" for guid in sorted_defs) + "\n", encoding="utf-8")
    assets = _export_records(
        helper,
        game,
        locales,
        out / "map-prop-records.json",
        "--guids-file",
        str(guids_file),
        include_root_models=True,
    )

    definitions_to_models = {}
    prop_models = {}
    blocking = {}
    for definition in sorted_defs:
        if definition not in assets:
            raise ValueError(f"Missing prop definition {definition:#018x} in local export")
        refs, _ = props.entity_model_refs(storage.read_record(assets[definition]))
        roots = sorted({model for model, client_only in refs if model and not client_only})
        movement_models = []
        for model in roots:
            if model not in assets:
                raise ValueError(f"Missing root model {model:#018x} in local export")
            if model not in blocking:
                blocking[model] = bool(props.model_shapes(storage.read_record(assets[model])))
            if blocking[model]:
                movement_models.append(model)
        if len(movement_models) > 1:
            raise ValueError(f"Prop definition {definition:#018x} has several blocking root models")
        if movement_models:
            model = movement_models[0]
            model_key = f"0x{model:016X}"
            definitions_to_models[f"0x{definition:016X}"] = model_key
            prop_models[model_key] = assets[model]
    if not prop_models:
        raise ValueError("The local map export produced no movement collision props")

    prop_modes = {
        game_maps.hex_guid(game_maps.guid(mode, 0xC5)): [game_maps.hex_guid(ident) for ident in sorted(allowed)]
        for mode, allowed in mode_ids.items()
    }

    prop_data = {
        "_source": "Local build 104319 movement collision props",
        "maps": map_placements,
        "defs": definitions_to_models,
        "models": prop_models,
        "modes": prop_modes,
    }
    (out / "collision_props_174.json").write_text(
        json.dumps(prop_data, indent=2) + "\n",
        encoding="utf-8",
        newline="\n",
    )
