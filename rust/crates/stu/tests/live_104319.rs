//! Live build 104319 STUv2 verification against `ORPHEUS_GAME_DIR`.

use std::path::PathBuf;

use orpheus_casc::{Game, guid_name};
use orpheus_stu::{Value, read};

const GRAPH: u16 = 0x01B;
const DEFINITION: u16 = 0x003;
const MODE: u16 = 0x0C5;

fn game() -> Game {
    let dir = PathBuf::from(
        std::env::var_os("ORPHEUS_GAME_DIR")
            .expect("set ORPHEUS_GAME_DIR to an Overwatch 1.74.0.0.104319 install"),
    );
    Game::open_any_locale(&dir).unwrap()
}

fn stored(game: &Game, kind: u16) -> Vec<u64> {
    game.guids(kind)
        .into_iter()
        .filter(|guid| game.is_stored(*guid))
        .collect()
}

fn int_val(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Int(value) => Some(*value),
        Value::UInt(value) => i64::try_from(*value).ok(),
        _ => None,
    }
}

#[test]
#[ignore = "requires local 104319 Overwatch install in ORPHEUS_GAME_DIR"]
fn every_stored_graph_definition_and_mode_decodes() {
    let game = game();
    for (kind, count, unknown) in [(GRAPH, 1587, 152), (DEFINITION, 3528, 0), (MODE, 25, 0)] {
        let guids = stored(&game, kind);
        assert_eq!(guids.len(), count);
        let mut nulls = 0;
        for (guid, bytes) in game.read_all(&guids) {
            let asset = read(&bytes.unwrap())
                .unwrap_or_else(|error| panic!("{}: {error}", guid_name(guid)));
            assert!(asset.root().is_some(), "{} has no root", guid_name(guid));
            nulls += asset.instances.iter().filter(|item| item.is_none()).count();
        }
        assert_eq!(nulls, unknown, "{kind:03X}");
    }
}

#[test]
#[ignore = "requires local 104319 Overwatch install in ORPHEUS_GAME_DIR"]
fn graph_01ca_and_dva_meka_0407_decode_expected_fields() {
    let game = game();

    // Verify Graph 01CA root + first entry message.
    let graph_guid = stored(&game, GRAPH)
        .into_iter()
        .find(|guid| guid & 0xFFFF_FFFF_FFFF == 0x01CA)
        .unwrap();
    let graph_asset = read(&game.read(graph_guid).unwrap()).unwrap();
    let root = graph_asset.root().unwrap();
    assert_eq!(root.class_name(), Some("STUStatescriptGraph"));
    assert_eq!(int_val(root.get("m_nodesBitCount")), Some(8));
    assert_eq!(int_val(root.get("m_BE8E52CD")), Some(1_845_772_726));
    let graph = graph_asset.resolve(root.get("m_graph").unwrap()).unwrap();
    let Some(Value::Array(items)) = graph.get("m_items") else {
        panic!("graph without items");
    };
    let entry = graph_asset.resolve(&items[0]).unwrap();
    assert_eq!(entry.class_name(), Some("STUStatescriptEntryGameMessage"));
    assert_eq!(int_val(entry.get("m_serverOnly")), Some(1));
    assert_eq!(int_val(entry.get("m_uniqueID")), Some(6));
    let message = graph_asset
        .resolve(entry.get("m_gameMessage").unwrap())
        .unwrap();
    let Some(Value::Guid(message)) = message.get("m_gameMessage") else {
        panic!("message without a GUID");
    };
    assert_eq!(guid_name(*message), "00000000003E.025");

    // Verify D.Va MEKA entity definition 0x0400000000000407 directly from binary STUv2.
    let meka_guid = stored(&game, DEFINITION)
        .into_iter()
        .find(|guid| guid & 0xFFFF_FFFF_FFFF == 0x0407)
        .unwrap();
    let meka_asset = read(&game.read(meka_guid).unwrap()).unwrap();
    let meka_root = meka_asset.root().unwrap();
    assert_eq!(meka_root.class_name(), Some("STUEntityDefinition"));
    let Some(Value::Map(component_map)) = meka_root.get("m_componentMap") else {
        panic!("D.Va MEKA entity definition missing m_componentMap");
    };
    let component_classes: Vec<&str> = component_map
        .iter()
        .filter_map(|(_, index)| meka_asset.instances.get((*index)?)?.as_ref())
        .filter_map(|obj| obj.class_name())
        .collect();
    assert!(
        component_classes.contains(&"STUCharacterMoverComponent"),
        "missing STUCharacterMoverComponent in {:?}",
        component_classes
    );
    assert!(
        component_classes.contains(&"STUStatescriptComponent"),
        "missing STUStatescriptComponent in {:?}",
        component_classes
    );
}
