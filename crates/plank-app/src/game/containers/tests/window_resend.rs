//! Window 0's own resend.

use super::*;

/// `sendAllPlayerInfo` sends `inventoryMenu`, also while another menu is open.
#[test]
fn the_inventory_resend_sends_window_zero_while_a_chest_is_open() {
    let mut game = Game::new();
    let pos = game.base;
    game.place(pos, state_of("minecraft:chest", &[]));
    assert!(game.use_block(ALEX, pos));
    game.take(ALEX);
    game.state
        .players
        .get_mut(&ALEX)
        .unwrap()
        .send_inventory_menu();
    let contents = decode::<ContainerSetContent>(&game.take(ALEX), cb::CONTAINER_SET_CONTENT);
    assert_eq!(contents.len(), 1);
    assert_eq!(contents[0].container_id, VarInt(0));
}
