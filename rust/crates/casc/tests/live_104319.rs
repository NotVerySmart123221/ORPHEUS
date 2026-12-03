//! Reads the local Overwatch 1.74.0.0.104319 install from `ORPHEUS_GAME_DIR`.

use std::path::PathBuf;

use orpheus_casc::{Game, guid_name};

const GRAPH: u16 = 0x01B;
const DEFINITION: u16 = 0x003;

fn game_dir() -> PathBuf {
    PathBuf::from(
        std::env::var_os("ORPHEUS_GAME_DIR")
            .expect("set ORPHEUS_GAME_DIR to an Overwatch 1.74.0.0.104319 install"),
    )
}

#[test]
#[ignore = "requires local 104319 Overwatch install in ORPHEUS_GAME_DIR"]
fn every_graph_and_definition_is_stored_reads_and_matches_its_key() {
    let game = Game::open_any_locale(&game_dir()).unwrap();
    assert_eq!(
        game.storage().info().get("Version"),
        Some("1.74.0.0.104319")
    );
    for (kind, count) in [(GRAPH, 1587), (DEFINITION, 3528)] {
        let guids = game.guids(kind);
        assert_eq!(guids.len(), count);
        assert!(guids.iter().all(|guid| game.is_stored(*guid)));
        for (guid, bytes) in game.read_all(&guids) {
            let bytes = bytes.unwrap_or_else(|error| panic!("{}: {error}", guid_name(guid)));
            assert_eq!(bytes.len(), game.asset(guid).unwrap().size as usize);
        }
    }
}
