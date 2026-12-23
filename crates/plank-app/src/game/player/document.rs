//! The document of a live player, as the commands read it: `data get`, `execute if data` and
//! `store`, `nbt=` selectors, `nbt` text components and the client's entity tag query. It comes
//! from the writer of the player file ([`plank_ports::player_document`] over
//! [`Player::document_request`]), with what a save takes from the level first (the ridden
//! vehicle and the ender pearls) read without taking it.

use std::sync::Arc;

use plank_nbt::{Compound, Tag};
use plank_ports::ConnectionId;

use super::super::ServerState;
use super::pearls::{PlayerPearls, write_pearls};

#[cfg(test)]
thread_local! {
    static BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many documents this thread has built (the tests of what a command builds).
#[cfg(test)]
pub(in crate::game) fn document_builds() -> usize {
    BUILDS.get()
}

impl ServerState {
    /// `Entity.saveWithoutId` of the player on `connection`; `None` when there is none.
    pub(in crate::game) fn player_document(&self, connection: ConnectionId) -> Option<Compound> {
        let player = self.players.get(&connection)?;
        #[cfg(test)]
        BUILDS.set(BUILDS.get() + 1);
        let mut save = player.document_request(self.world_uuid_of(player.level()));
        let mut raw = save.raw.take().map_or_default(Arc::unwrap_or_clone);
        let store = self
            .level_stores()
            .into_iter()
            .find(|(world, _)| world.level == player.level())
            .map(|(_, store)| store);
        let vehicle = store.and_then(|store| {
            match crate::game::riding::live_root_vehicle(store, player) {
                Some(stack) => {
                    raw.insert("RootVehicle", stack);
                }
                None => {
                    raw.remove("RootVehicle");
                }
            }
            player
                .vehicle()
                .and_then(|id| store.get(id))
                .map(|entity| entity.base.pos)
        });
        write_pearls(
            &PlayerPearls {
                saved: Some(self.live_pearls(player.uuid().as_u128())),
            },
            &mut raw,
        );
        save.raw = Some(Arc::new(raw));
        let mut data = plank_ports::player_document(
            &save,
            player.uuid(),
            crate::game::now_ms(),
            crate::game::stats::data_version(),
        );
        // `saveWithoutId` never writes the type id; a passenger's `Pos` is the vehicle's x
        // and z with its own y.
        data.remove("id");
        if let Some(vehicle) = vehicle {
            data.insert(
                "Pos",
                Tag::List(vec![
                    Tag::Double(vehicle.x),
                    Tag::Double(player.pos().y),
                    Tag::Double(vehicle.z),
                ]),
            );
        }
        Some(data)
    }

    /// [`ServerState::player_document`] with the held stack as `SelectedItem`
    /// (`NbtPredicate.getEntityTagToCompare`), which every command reads.
    pub(in crate::game) fn player_tag_to_compare(
        &self,
        connection: ConnectionId,
    ) -> Option<Compound> {
        let mut data = self.player_document(connection)?;
        let selected = self.players.get(&connection)?.main_hand_stack();
        if !selected.is_empty()
            && let Ok(tag) = selected.to_nbt()
        {
            data.insert("SelectedItem", Tag::Compound(tag));
        }
        Some(data)
    }
}
