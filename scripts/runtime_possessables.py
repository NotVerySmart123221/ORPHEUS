"""Import .003 entity definitions, StateScript graphs, and movers for possessable alternate bodies."""

import json
import math
from pathlib import Path
import xml.etree.ElementTree as ET


DRAGON_NS = "https://yretenai.com/dragonml/v1"
DRAGON_NAME = f"{{{DRAGON_NS}}}name"
DRAGON_MAP = f"{{{DRAGON_NS}}}map"

MOVER_FIELDS = (
    ("m_1972C687", "stand_height"),
    ("m_7A70E3E3", "stand_radius"),
    ("m_4A576BC2", "stand_pogo"),
    ("m_03E04168", "crouch_height"),
    ("m_915FF368", "crouch_radius"),
    ("m_D97B3735", "crouch_pogo"),
    ("m_D4AE9D05", "ground_circle_radius"),
    ("m_5C6B4602", "ground_circle_rays"),
    ("m_6B7FDB90", "pogo_frequency"),
    ("m_E54438F7", "pogo_damping"),
    ("m_AEBAD1B0", "max_slope"),
    ("m_08FFAA0A", "step_down"),
    ("m_CFD3E635", "run_forward"),
    ("m_61D6B4E9", "run_backward"),
    ("m_19452F15", "run_strafe"),
    ("m_B470B8DA", "crouch_forward"),
    ("m_AA6F4CE1", "crouch_backward"),
    ("m_0DDD18C3", "crouch_strafe"),
    ("m_DAA0618B", "accel_ground"),
    ("m_E631BA84", "accel_air"),
    ("m_D24BF4E6", "accel_air_touching"),
    ("m_E0A0FE25", "decel_ground_base"),
    ("m_6F25AA23", "decel_ground_base_speed"),
    ("m_4E03E892", "decel_ground_per_speed"),
    ("m_142DA8D4", "decel_air_base"),
    ("m_031FE7EE", "decel_air_base_speed"),
    ("m_8895A9C8", "decel_air_per_speed"),
    ("m_EC289987", "jump_speed"),
    ("m_C2C40969", "gravity_scale"),
    ("m_B74245E8", "terminal_velocity"),
    ("m_975F21A5", "terminal_velocity_up"),
    ("m_B99EC983", "ground_gravity_accel"),
    ("m_CEF4898C", "ground_gravity_decel"),
    ("m_D4A3C694", "character_collision"),
)

MOVER_DEFAULTS = {
    "ground_circle_radius": 0.25,
    "ground_circle_rays": 4.0,
    "accel_air_touching": 0.5,
    "character_collision": 1.0,
}

MOVER_INT_FIELDS = {"ground_circle_rays", "character_collision"}


def possessable_entities(bundle):
    """Return 0x0400... entity GUIDs spawned as possessable alternate bodies outside `bodies`."""
    bodies = bundle.get("bodies") or {}
    result = set()
    for graph in bundle.get("graphs", []):
        if not isinstance(graph, dict):
            continue
        nodes = graph.get("nodes") or ()
        if not any(isinstance(node, dict) and node.get("class") == "STU_CA861E44" for node in nodes):
            continue
        for node in nodes:
            if not isinstance(node, dict) or node.get("class") != "STU_B6E3C77D":
                continue
            fields = node.get("fields") or {}
            entity_def = fields.get("m_entityDefinition")
            if not isinstance(entity_def, dict):
                continue
            guid = entity_def.get("m_entityDef")
            if isinstance(guid, str) and guid.startswith("0x0400") and guid not in bodies:
                result.add(guid)
    return result


def _record_roots(record):
    roots = []
    for binding in (*record.get("graphs", ()), *record.get("server_graphs", ())):
        if not isinstance(binding, dict):
            return None
        index = binding.get("graph")
        if index is not None:
            if type(index) is not int:
                return None
            roots.append(index)
    manager = record.get("manager")
    if manager is not None:
        if type(manager) is not int:
            return None
        roots.append(manager)
    for weapon in record.get("weapons", ()):
        if weapon is not None:
            if type(weapon) is not int:
                return None
            roots.append(weapon)
    return roots


def possessable_entity_issue(bundle):
    """Return the first missing definition, target tag, or reachable graph for possessable bodies."""
    needed = sorted(possessable_entities(bundle))
    if not needed:
        return None
    entities = bundle.get("entities")
    edges = bundle.get("possessable_graph_dependencies")
    if not isinstance(entities, dict) or not isinstance(edges, dict):
        return "Invalid possessable entity catalog or graph dependency table."
    loaded = {
        g["index"]
        for g in bundle.get("graphs", [])
        if isinstance(g, dict) and type(g.get("index")) is int
    }
    missing = set(bundle.get("missing", []))
    pending = set()
    for guid in needed:
        record = entities.get(guid)
        if (
            not isinstance(record, dict)
            or not isinstance(record.get("graphs"), list)
            or not isinstance(record.get("weapons"), list)
            or not isinstance(record.get("target_tags"), list)
            or not isinstance(record.get("component92_present"), bool)
        ):
            return f"Missing possessable entity definition or target tags for {guid}."
        roots = _record_roots(record)
        if roots is None:
            return f"Invalid StateScript binding for possessable entity {guid}."
        pending.update(roots)

    checked = set()
    while pending:
        index = pending.pop()
        if index in checked or index in missing:
            continue
        children = edges.get(str(index))
        if index not in loaded or not isinstance(children, list):
            return f"Missing possessable entity graph or dependency record {index:04X}."
        if any(type(child) is not int or child <= 0 for child in children):
            return f"Invalid child reference in possessable entity graph {index:04X}."
        checked.add(index)
        pending.update(children)
    return None


def possessable_mover_issue(bundle, movers_path):
    """Return an error string if any possessable entity lacks a character mover entry."""
    needed = sorted(possessable_entities(bundle))
    if not needed:
        return None
    movers_path = Path(movers_path)
    if not movers_path.is_file():
        return f"Missing character mover catalog: {movers_path.name}"
    try:
        data = json.loads(movers_path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        return f"Invalid character mover catalog {movers_path.name}: {error}"
    if not isinstance(data, dict):
        return f"Invalid character mover catalog: {movers_path.name}"
    for guid in needed:
        if not isinstance(data.get(guid), dict):
            return f"Missing character mover for possessable entity {guid}."
    return None


def import_possessable_entities(bundle, xml_003, enums, extractor):
    """Import possessable .003 entity definitions and all reachable .01B graphs into `bundle`."""
    xml_003 = Path(xml_003)
    entities = bundle.setdefault("entities", {})
    known = {g["index"] for g in bundle["graphs"]}
    missing = set(bundle.get("missing", []))
    edges = dict(bundle.get("possessable_graph_dependencies") or {})
    additional = []
    pending_entities = possessable_entities(bundle)
    processed = set()

    while pending_entities:
        guid = min(pending_entities)
        pending_entities.remove(guid)
        processed.add(guid)
        index = int(guid, 16) & 0xFFFFFFFFFFFF
        path = xml_003 / f"{index:012X}.003.xml"
        if not path.is_file():
            raise ValueError(f"Missing possessable entity definition {path.name}")
        record, references = extractor.body_record(path, enums, None, f"entity {index:04X}")
        if guid not in entities:
            entities[guid] = record
        else:
            existing = entities[guid]
            for key, value in record.items():
                existing.setdefault(key, value)
        roots = _record_roots(record)
        if roots is None:
            raise ValueError(f"Invalid StateScript binding in {path.name}")
        pending_graphs = set(roots) | set(references)
        while pending_graphs:
            g_idx = pending_graphs.pop()
            if g_idx in missing or str(g_idx) in edges:
                continue
            g_path = xml_003.parent / "01B" / f"{g_idx:012X}.01B.xml"
            if not g_path.is_file():
                missing.add(g_idx)
                continue
            g_xml = extractor.GraphXml(g_path, enums)
            children = sorted(g_xml.graph_refs())
            edges[str(g_idx)] = children
            pending_graphs.update(children)
            if g_idx not in known:
                additional.append(g_xml.record(g_idx))
                known.add(g_idx)
                missing.discard(g_idx)
        pending_entities.update(
            possessable_entities({"graphs": additional, "bodies": bundle.get("bodies", {})}) - processed
        )

    bundle["graphs"] = sorted([*bundle["graphs"], *additional], key=lambda g: g["index"])
    recovered = {g["index"] for g in additional}
    bundle["missing"] = sorted(missing - recovered)
    bundle["possessable_graph_dependencies"] = edges
    return recovered


def _extract_character_mover(xml_path):
    root = ET.parse(xml_path).getroot()
    if root.tag != "STUEntityDefinition":
        raise ValueError(f"Expected STUEntityDefinition in {xml_path.name}")
    maps = [child for child in root if child.attrib.get(DRAGON_NAME) == "m_componentMap"]
    if len(maps) != 1 or maps[0].tag != DRAGON_MAP:
        raise ValueError(f"Missing or invalid m_componentMap in {xml_path.name}")
    entries = [child for child in maps[0] if child.tag == "STUCharacterMoverComponent"]
    if len(entries) != 1:
        raise ValueError(f"Missing or duplicate STUCharacterMoverComponent in {xml_path.name}")
    values = [
        child
        for child in entries[0]
        if child.tag == "STUCharacterMoverComponent" and child.attrib.get(DRAGON_NAME) == "dragon:value"
    ]
    if len(values) != 1:
        raise ValueError(f"Missing or duplicate character mover value in {xml_path.name}")
    value = values[0]

    result = {}
    for hash_name, field_name in MOVER_FIELDS:
        raw = value.attrib.get(hash_name)
        if raw is not None:
            number = float(raw.replace(",", "."))
        elif field_name in MOVER_DEFAULTS:
            number = MOVER_DEFAULTS[field_name]
        else:
            raise ValueError(f"Missing mover field {hash_name} ({field_name}) in {xml_path.name}")
        if not math.isfinite(number) or number < 0.0:
            raise ValueError(f"Invalid mover field {hash_name} ({field_name}) in {xml_path.name}")
        if field_name in MOVER_INT_FIELDS:
            if not number.is_integer() or number > 0xFFFFFFFF:
                raise ValueError(f"Invalid integer mover field {field_name} in {xml_path.name}")
            result[field_name] = int(number)
        else:
            result[field_name] = number

    if result["stand_radius"] <= 0.0 or result["stand_height"] < 2.0 * result["stand_radius"]:
        raise ValueError(f"Invalid standing mover capsule in {xml_path.name}")
    if result["crouch_radius"] <= 0.0 or result["crouch_height"] <= 0.0:
        raise ValueError(f"Invalid crouching mover capsule in {xml_path.name}")
    return result


def import_possessable_movers(movers_path, bundle, xml_003):
    """Add missing character movers for possessable bodies into `game_movers_174.json`."""
    needed = sorted(possessable_entities(bundle))
    if not needed:
        return 0
    movers_path = Path(movers_path)
    xml_003 = Path(xml_003)
    table = json.loads(movers_path.read_text(encoding="utf-8"))
    if not isinstance(table, dict):
        raise ValueError(f"Expected object in {movers_path.name}")

    added = 0
    for guid in needed:
        if isinstance(table.get(guid), dict):
            continue
        index = int(guid, 16) & 0xFFFFFFFFFFFF
        xml_path = xml_003 / f"{index:012X}.003.xml"
        if not xml_path.is_file():
            raise ValueError(f"Missing possessable entity XML for mover: {xml_path.name}")
        table[guid] = _extract_character_mover(xml_path)
        added += 1

    if added:
        # Unlink first so staged hardlinks into --inputs are never mutated in place.
        movers_path.unlink(missing_ok=True)
        movers_path.write_text(json.dumps(table, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return added
