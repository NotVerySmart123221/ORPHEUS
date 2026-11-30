"""Test PvP map selection and authored room placements without game files."""

from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from xml.etree import ElementTree as ET

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from runtime_room_bindings import attach_room_scripts
from runtime_map_records import PVP_MODES, collision_members, map_headers, pvp_headers


class RuntimeMapRecordsTest(unittest.TestCase):
    def test_selected_headers_keep_variants_and_exclude_lobbies(self):
        variants = [{"map": index, "modes": [mode], "state": "Disabled"}
                    for index, mode in enumerate(PVP_MODES, 1)]
        lobby = {"map": 5, "modes": [0x15], "path": "Maps\\LobbyMaps\\Menu", "state": "Enabled"}
        arena = {"map": 6, "modes": [0x10], "state": "Enabled"}
        menu = {"map": 7, "modes": [], "state": "Enabled"}
        maps = SimpleNamespace(headers=lambda _: [lobby, *variants, arena, menu])
        self.assertEqual(list(map_headers(maps, None).values()), [lobby, *variants, arena])
        selected = pvp_headers(maps, None)
        self.assertEqual(list(selected.values()), variants)
        self.assertEqual(collision_members(selected)[:2], ("collision/0001.col", "collision/0001.rays.col"))
        self.assertEqual(len(collision_members(selected)), 8)

    def test_room_instance_overrides_definition_and_keeps_other_values(self):
        def graph(container, number, value):
            return f'''<array d:name="{container}">
                <STUStatescriptGraphWithOverrides>
                    <ref d:name="m_graph" GUID="000000000001.01B" />
                    <array><STUStatescriptSchemaEntry>
                        <ref d:name="m_0D09D2D9" GUID="{number:012X}.01C" />
                        <STUConfigVarInt d:name="m_value" m_value="{value}" />
                    </STUStatescriptSchemaEntry></array>
                </STUStatescriptGraphWithOverrides>
            </array>'''

        ns = 'xmlns:d="https://yretenai.com/dragonml/v1"'
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            definition = graph("m_B634821A", 1, 7).replace(
                "</STUStatescriptSchemaEntry>", """</STUStatescriptSchemaEntry>
                <STUStatescriptSchemaEntry>
                    <ref d:name="m_0D09D2D9" GUID="000000000002.01C" />
                    <STUConfigVarBool d:name="m_value" m_value="1" />
                </STUStatescriptSchemaEntry>""", 1)
            (root / "000000000004.003.xml").write_text(
                f'<entity {ns}><STUStatescriptComponent>{definition}</STUStatescriptComponent></entity>',
                encoding="utf-8",
            )
            instance = ET.fromstring(f'<STUStatescriptComponentInstanceData {ns}>'
                                     f'{graph("m_6D10093E", 1, 0)}</STUStatescriptComponentInstanceData>')
            room = {"placeable": 23}
            attach_room_scripts(root, [room], 23, [{"definition": 4}], [[instance]], lambda _: [9, 9])
            self.assertEqual(room["script_bindings"], [{"graph": 1, "variables": {1: 0, 2: True}}])
            self.assertEqual(room["target_tags"], [0x0D60000000000009])


if __name__ == "__main__":
    unittest.main()
