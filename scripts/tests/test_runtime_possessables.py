"""Unit tests for possessable entity, graph closure, and character mover export."""

import json
import os
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from runtime_possessables import (
    MOVER_FIELDS,
    import_possessable_entities,
    import_possessable_movers,
    possessable_entities,
    possessable_entity_issue,
    possessable_mover_issue,
)


def _mover_xml(stand_height=2.3, stand_radius=0.75):
    attrs = {}
    for hash_name, field_name in MOVER_FIELDS:
        if field_name == "stand_height":
            attrs[hash_name] = str(stand_height)
        elif field_name == "stand_radius":
            attrs[hash_name] = str(stand_radius)
        elif field_name == "crouch_height":
            attrs[hash_name] = str(stand_height)
        elif field_name == "crouch_radius":
            attrs[hash_name] = str(stand_radius)
        elif field_name in ("ground_circle_rays", "character_collision"):
            attrs[hash_name] = "4" if field_name == "ground_circle_rays" else "1"
        else:
            attrs[hash_name] = "1.5"
    attr_text = " ".join(f'{k}="{v}"' for k, v in attrs.items())
    return (
        '<?xml version="1.0" encoding="utf-8"?>'
        '<STUEntityDefinition xmlns:dragon="https://yretenai.com/dragonml/v1">'
        '<dragon:map dragon:name="m_componentMap">'
        "<STUCharacterMoverComponent>"
        f'<STUCharacterMoverComponent dragon:name="dragon:value" {attr_text} />'
        "</STUCharacterMoverComponent>"
        "</dragon:map>"
        "</STUEntityDefinition>"
    )


class _FakeGraphXml:
    def __init__(self, path, _enums):
        self._data = json.loads(Path(path).read_text(encoding="utf-8"))

    def graph_refs(self):
        return self._data.get("refs", [])

    def record(self, index):
        return {"index": index, "nodes": self._data.get("nodes", [])}


class _FakeExtractor:
    GraphXml = _FakeGraphXml

    @staticmethod
    def body_record(path, _enums, _hero, _label):
        data = json.loads(Path(path).read_text(encoding="utf-8"))
        return data["record"], data.get("refs", [])


class RuntimePossessablesTest(unittest.TestCase):
    def _sample_bundle(self):
        return {
            "version": 1,
            "bodies": {"0x040000000000040A": {"name": "Pilot"}},
            "graphs": [
                {
                    "index": 618,
                    "nodes": [
                        {"class": "STU_CA861E44", "fields": {}},
                        {
                            "class": "STU_B6E3C77D",
                            "fields": {
                                "m_entityDefinition": {"m_entityDef": "0x0400000000000407"}
                            },
                        },
                        {
                            "class": "STU_B6E3C77D",
                            "fields": {
                                "m_entityDefinition": {"m_entityDef": "0x040000000000040A"}
                            },
                        },
                    ],
                },
                {
                    "index": 999,
                    "nodes": [
                        {
                            "class": "STU_B6E3C77D",
                            "fields": {
                                "m_entityDefinition": {"m_entityDef": "0x0400000000009999"}
                            },
                        }
                    ],
                },
            ],
            "missing": [],
        }

    def test_discovers_only_non_body_entities_in_possess_graphs(self):
        bundle = self._sample_bundle()
        self.assertEqual(possessable_entities(bundle), {"0x0400000000000407"})

    def test_empty_possessables_pass_without_movers_file(self):
        bundle = {"version": 1, "bodies": {}, "graphs": [{"index": 42, "nodes": []}]}
        self.assertIsNone(possessable_entity_issue(bundle))
        self.assertIsNone(possessable_mover_issue(bundle, Path("does-not-exist.json")))

    def test_imports_entities_graphs_and_skips_missing_01b_cleanly(self):
        bundle = self._sample_bundle()
        self.assertIsNotNone(possessable_entity_issue(bundle))
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            xml_003 = root / "003"
            xml_01b = root / "01B"
            xml_003.mkdir()
            xml_01b.mkdir()
            (xml_003 / "000000000407.003.xml").write_text(
                json.dumps(
                    {
                        "record": {
                            "name": "entity 0407",
                            "graphs": [{"graph": 630}],
                            "manager": 21,
                            "weapons": [None, 1290],
                        },
                        "refs": [630],
                    }
                ),
                encoding="utf-8",
            )
            (xml_01b / "000000000276.01B.xml").write_text(json.dumps({"refs": [1290]}), encoding="utf-8")
            (xml_01b / "000000000015.01B.xml").write_text(json.dumps({"refs": [0x0F9C]}), encoding="utf-8")
            (xml_01b / "00000000050A.01B.xml").write_text(json.dumps({"refs": []}), encoding="utf-8")

            added = import_possessable_entities(bundle, xml_003, None, _FakeExtractor)
            self.assertEqual(added, {21, 630, 1290})
            self.assertIn("0x0400000000000407", bundle["entities"])
            self.assertIn(0x0F9C, bundle["missing"])
            # Before target_tags::apply, target_tags / component92_present are still required.
            self.assertIn("target tags", possessable_entity_issue(bundle))
            bundle["entities"]["0x0400000000000407"]["target_tags"] = ["0x0D60000000000001"]
            bundle["entities"]["0x0400000000000407"]["component92_present"] = True
            self.assertIsNone(possessable_entity_issue(bundle))

    def test_imports_movers_without_mutating_hardlinked_source(self):
        bundle = self._sample_bundle()
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            xml_003 = root / "003"
            xml_003.mkdir()
            (xml_003 / "000000000407.003.xml").write_text(_mover_xml(), encoding="utf-8")

            source_movers = root / "source_movers.json"
            staged_movers = root / "staged_movers.json"
            initial = {"0x040000000000040A": {"stand_height": 1.8}}
            source_movers.write_text(json.dumps(initial), encoding="utf-8")
            os.link(source_movers, staged_movers)

            self.assertIn("0x0400000000000407", possessable_mover_issue(bundle, staged_movers))
            added = import_possessable_movers(staged_movers, bundle, xml_003)
            self.assertEqual(added, 1)
            self.assertIsNone(possessable_mover_issue(bundle, staged_movers))

            staged_data = json.loads(staged_movers.read_text(encoding="utf-8"))
            self.assertAlmostEqual(staged_data["0x0400000000000407"]["stand_height"], 2.3)
            self.assertEqual(staged_data["0x0400000000000407"]["ground_circle_rays"], 4)
            # Hardlinked source must remain untouched.
            source_data = json.loads(source_movers.read_text(encoding="utf-8"))
            self.assertNotIn("0x0400000000000407", source_data)


if __name__ == "__main__":
    unittest.main()
