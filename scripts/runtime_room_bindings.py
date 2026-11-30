"""Attach room StateScript placements to a local 104319 map catalog."""

from functools import cache
import xml.etree.ElementTree as ET

DRAGON = "{https://yretenai.com/dragonml/v1}"
TAG_TYPE = 0x0D60 << 48
TEAM = {"TeamBlue": 0, "x12111B22": 0, "TeamRed": 1}


def index(reference):
    return int(reference.split(".")[0], 16)


def scalar(class_name, value):
    if class_name == "STUConfigVarBool":
        return str(value).lower() in ("true", "1")
    if class_name == "STUConfigVarInt":
        return int(value)
    if class_name == "STUConfigVarFloat":
        return float(value)
    if class_name == "STU_BD6CC023":
        return TEAM.get(value, value if isinstance(value, int) else None)
    return None


def xml_bindings(container):
    for graph in container:
        ref = next((c for c in graph if c.get(DRAGON + "name") == "m_graph"), None)
        if ref is None:
            continue
        values = {}
        for row in graph.iter("STUStatescriptSchemaEntry"):
            fields = {value.get(DRAGON + "name"): value for value in row}
            override = fields.get("m_value")
            if override is not None:
                team = override.findtext("TeamIndex")
                value = scalar(override.tag, override.get("m_value", override.get("m_6CE7A900", team)))
                if value is not None:
                    values[index(fields["m_0D09D2D9"].get("GUID"))] = value
        yield index(ref.get("GUID")), values


@cache
def definition_bindings(xml, definition):
    document = ET.parse(xml / f"{definition:012X}.003.xml")
    return {
        graph: values
        for component in document.getroot().iter("STUStatescriptComponent")
        for container in component if container.get(DRAGON + "name") == "m_B634821A"
        for graph, values in xml_bindings(container)
    }


def attach_room_scripts(xml, rooms, base, entities, instances, target_tags):
    for room in rooms:
        offset = room["placeable"] - base
        if not 0 <= offset < len(entities):
            raise ValueError(f"Room placement {room['placeable']} has no map entity")
        definition = entities[offset]["definition"] & 0xFFFFFFFFFFFF
        bindings = {graph: dict(values) for graph, values in definition_bindings(xml, definition).items()}
        for component in instances[offset]:
            if component.tag != "STUStatescriptComponentInstanceData":
                continue
            for container in component:
                if container.get(DRAGON + "name") == "m_6D10093E":
                    for graph, values in xml_bindings(container):
                        bindings.setdefault(graph, {}).update(values)
        room["script_bindings"] = [{"graph": graph, "variables": values} for graph, values in sorted(bindings.items())]
        room["target_tags"] = sorted({TAG_TYPE | tag for tag in target_tags(instances[offset])})
