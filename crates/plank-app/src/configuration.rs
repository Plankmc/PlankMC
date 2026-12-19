//! The configuration phase content: what vanilla's `SynchronizeRegistriesTask` sends.

use bytes::Bytes;
use plank_data::GameVersion;
use plank_data::registry::{registry_data_tables, synced_registries};
use plank_data::tags::network_tags;
use plank_ports::ConfigurationPlan;
use plank_protocol::packets::configuration::{
    CustomPayload, FinishConfiguration, KnownPack, RegistryData, RegistryEntry, RegistryTags,
    SelectKnownPacksRequest, TagEntries, UpdateEnabledFeatures, UpdateTags,
};
use plank_protocol::types::{Nbt, RawBytes, VarInt};
use plank_protocol::{Encode, EncodeError, Packet, encode_packet};
use plank_types::Identifier;

/// The vanilla core data pack, which every vanilla client of the same version knows.
pub fn core_pack(game_version: GameVersion) -> KnownPack {
    KnownPack {
        namespace: "minecraft".into(),
        id: "core".into(),
        version: game_version.name().into(),
    }
}

fn encode<P: Packet + Encode>(packet: &P) -> Result<Bytes, EncodeError> {
    encode_packet(packet).map(Bytes::from)
}

/// Generated identifiers are validated by the code generator, so parsing cannot fail; a
/// failure would be a code generation bug.
fn id(text: &str) -> Identifier {
    Identifier::parse(text).unwrap_or_else(|e| panic!("generated identifier {text}: {e}"))
}

/// Builds the plan once at startup; every connection shares it.
pub fn build_plan(
    brand: &str,
    game_version: GameVersion,
) -> Result<ConfigurationPlan, EncodeError> {
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut brand_data = Vec::new();
    brand.encode(&mut brand_data)?;

    let known_packs = vec![core_pack(game_version)];
    let initial = vec![
        encode(&CustomPayload {
            channel: id("minecraft:brand"),
            data: RawBytes(brand_data),
        })?,
        encode(&UpdateEnabledFeatures {
            features: vec![id("minecraft:vanilla")],
        })?,
        encode(&SelectKnownPacksRequest {
            packs: known_packs.clone(),
        })?,
    ];

    let synced = synced_registries(game_version);
    let tags = encode(&update_tags(game_version))?;
    let mut registries = Vec::with_capacity(synced.len() + 1);
    for registry in synced {
        registries.push(encode(&RegistryData {
            registry: id(registry.name),
            entries: registry
                .entries
                .iter()
                .map(|entry| RegistryEntry {
                    id: id(entry),
                    data: None,
                })
                .collect(),
        })?);
    }
    registries.push(tags.clone());

    let mut registries_with_data = Vec::with_capacity(synced.len() + 1);
    for registry in synced {
        registries_with_data.push(encode(&registry_with_data(registry.name, game_version))?);
    }
    registries_with_data.push(tags);

    Ok(ConfigurationPlan {
        initial,
        known_packs,
        registries,
        registries_with_data,
        finish: encode(&FinishConfiguration)?,
    })
}

/// A registry with every entry's data, converted from the vanilla JSON to NBT. Vanilla's
/// network codecs ignore fields they do not know (biomes are already reduced to their network
/// fields by `xtask extract-data`).
fn registry_with_data(name: &str, game_version: GameVersion) -> RegistryData {
    let entries = registry_data_tables(game_version)
        .iter()
        .find(|(registry, _)| *registry == name)
        .map_or_else(
            || panic!("generated data lacks entry data for {name}"),
            |(_, entries)| *entries,
        )
        .iter()
        .map(|(entry, json)| {
            let value: serde_json::Value = serde_json::from_str(json)
                .unwrap_or_else(|e| panic!("generated JSON for {entry} is invalid: {e}"));
            RegistryEntry {
                id: id(entry),
                data: Some(Nbt(plank_nbt::from_json(&value))),
            }
        })
        .collect();
    RegistryData {
        registry: id(name),
        entries,
    }
}

/// Every network tag, as sent by vanilla's `TagNetworkSerialization`.
pub fn update_tags(game_version: GameVersion) -> UpdateTags {
    let tags = network_tags(game_version);
    UpdateTags {
        registries: tags
            .iter()
            .map(|registry| RegistryTags {
                registry: id(registry.registry),
                tags: registry
                    .tags
                    .iter()
                    .map(|tag| TagEntries {
                        name: id(tag.name),
                        entries: tag
                            .ids
                            .iter()
                            .map(|&i| VarInt(i32::try_from(i).unwrap_or(i32::MAX)))
                            .collect(),
                    })
                    .collect(),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_protocol::decode_exact;
    use plank_protocol::frame::split_packet_id;
    use plank_protocol::ids::configuration::clientbound as cb;

    #[test]
    fn plan_sends_every_synced_registry_then_tags() {
        let plan = build_plan("Plank", GameVersion::V26_3).unwrap();
        assert_eq!(plan.initial.len(), 3);
        let synced = synced_registries(GameVersion::V26_3).len();
        assert_eq!(plan.registries.len(), synced + 1);
        let ids: Vec<i32> = plan
            .registries
            .iter()
            .map(|p| split_packet_id(p).unwrap().0)
            .collect();
        assert!(ids[..synced].iter().all(|&i| i == cb::REGISTRY_DATA));
        assert_eq!(*ids.last().unwrap(), cb::UPDATE_TAGS);
        assert_eq!(
            split_packet_id(&plan.finish).unwrap().0,
            cb::FINISH_CONFIGURATION
        );
    }

    #[test]
    fn full_registry_data_carries_nbt_for_every_entry() {
        let plan = build_plan("Plank", GameVersion::V26_3).unwrap();
        assert_eq!(plan.registries_with_data.len(), plan.registries.len());
        let synced = synced_registries(GameVersion::V26_3).len();
        for packet in &plan.registries_with_data[..synced] {
            let (_, body) = split_packet_id(packet).unwrap();
            let data: RegistryData = decode_exact(body).unwrap();
            assert!(
                data.entries
                    .iter()
                    .all(|e| matches!(e.data, Some(Nbt(Some(_))))),
                "{} has entries without data",
                data.registry
            );
        }
        // The overworld dimension type keeps its height in the NBT.
        let (_, body) = split_packet_id(&plan.registries_with_data[18]).unwrap();
        let dims: RegistryData = decode_exact(body).unwrap();
        assert_eq!(dims.registry.as_str(), "minecraft:dimension_type");
        let Some(Nbt(Some(overworld))) = &dims.entries[0].data else {
            panic!("no data")
        };
        assert_eq!(
            overworld.as_compound().and_then(|c| c.get("height")),
            Some(&plank_nbt::Tag::Int(384))
        );
    }

    #[test]
    fn registry_entries_follow_the_session_version() {
        let entries = |version: GameVersion, name: &str| -> Vec<String> {
            let plan = build_plan("Plank", version).unwrap();
            let data = plan
                .registries
                .iter()
                .find_map(|packet| {
                    let (_, body) = split_packet_id(packet).ok()?;
                    let data = decode_exact::<RegistryData>(body).ok()?;
                    (data.registry.as_str() == name).then_some(data)
                })
                .unwrap();
            data.entries
                .iter()
                .map(|entry| entry.id.to_string())
                .collect()
        };
        let expected = |names: &[&str]| {
            names
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>()
        };
        // 26.4 added the honeycomb block transformer.
        assert_eq!(
            entries(GameVersion::V26_3, "minecraft:block_transformer"),
            expected(&["minecraft:axe", "minecraft:hoe", "minecraft:shovel"])
        );
        assert_eq!(
            entries(GameVersion::V26_4, "minecraft:block_transformer"),
            expected(&[
                "minecraft:axe",
                "minecraft:hoe",
                "minecraft:honeycomb",
                "minecraft:shovel"
            ])
        );
        // A version's data-fill entries are that version's, not the canonical tables'.
        let data_entries = |version: GameVersion| -> Vec<String> {
            let plan = build_plan("Plank", version).unwrap();
            let packet = plan
                .registries_with_data
                .iter()
                .find(|packet| {
                    split_packet_id(packet)
                        .ok()
                        .and_then(|(_, body)| decode_exact::<RegistryData>(body).ok())
                        .is_some_and(|data| data.registry.as_str() == "minecraft:block_transformer")
                })
                .unwrap();
            let (_, body) = split_packet_id(packet).unwrap();
            let data = decode_exact::<RegistryData>(body).unwrap();
            data.entries
                .iter()
                .map(|entry| entry.id.to_string())
                .collect()
        };
        assert_eq!(data_entries(GameVersion::V26_3).len(), 3);
        assert_eq!(data_entries(GameVersion::V26_4).len(), 4);
    }

    #[test]
    fn brand_payload_is_a_string() {
        let plan = build_plan("Plank", GameVersion::V26_3).unwrap();
        let (id, body) = split_packet_id(&plan.initial[0]).unwrap();
        assert_eq!(id, cb::CUSTOM_PAYLOAD);
        // "minecraft:brand" then String "Plank".
        assert!(body.ends_with(&[5, b'P', b'l', b'a', b'n', b'k']));
    }
}
