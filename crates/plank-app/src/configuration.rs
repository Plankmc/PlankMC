//! The configuration phase content: what vanilla's `SynchronizeRegistriesTask` sends.

use bytes::Bytes;
use plank_data::GameVersion;
use plank_data::registry::{registry_data_tables, synced_registries};
use plank_data::tags::network_tags;
use plank_ports::{ConfigurationPlan, PackOffer};
use plank_protocol::packets::configuration::{
    CustomPayload, FinishConfiguration, KnownPack, RegistryData, RegistryEntry, RegistryTags,
    ResourcePackPush, SelectKnownPacksRequest, ServerLinkEntry, ServerLinkType, ServerLinks,
    TagEntries, UpdateEnabledFeatures, UpdateTags,
};
use plank_protocol::types::{BoundedString, Nbt, RawBytes, VarInt};
use plank_protocol::{Encode, EncodeError, Packet, encode_packet};
use plank_types::{Identifier, TextComponent};
use tracing::warn;

use crate::settings::ServerResourcePack;

/// The vanilla core data pack of `release`, which every vanilla client of that release knows.
pub fn core_pack(release: &str) -> KnownPack {
    KnownPack {
        namespace: "minecraft".into(),
        id: "core".into(),
        version: release.into(),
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

/// Builds the plan once at startup; every connection shares it. `pack` is the configured
/// server resource pack, pushed after the registries; its prompt JSON is parsed here (a
/// prompt that does not parse warns and is dropped, as vanilla's pack info builder does).
pub fn build_plan(
    brand: &str,
    game_version: GameVersion,
    pack: Option<&ServerResourcePack>,
    bug_report_link: Option<&str>,
) -> Result<ConfigurationPlan, EncodeError> {
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut brand_data = Vec::new();
    brand.encode(&mut brand_data)?;

    let known_packs = vec![core_pack(game_version.release_name())];
    // A client of another accepted release knows the core pack under its own release name, so
    // it is offered that one and still skips the registry contents.
    let mut alternate_offers = Vec::new();
    for &protocol in game_version.accepted_protocols() {
        let Some(release) = game_version.release_of_protocol(protocol) else {
            continue;
        };
        if protocol == game_version.protocol() {
            continue;
        }
        let packs = vec![core_pack(release)];
        alternate_offers.push(PackOffer {
            protocol,
            request: encode(&SelectKnownPacksRequest {
                packs: packs.clone(),
            })?,
            known_packs: packs,
        });
    }
    let mut initial = vec![encode(&CustomPayload {
        channel: id("minecraft:brand"),
        data: RawBytes(brand_data),
    })?];
    // The server links go out after the brand, before the feature flags (only the bug
    // report link exists in vanilla's properties).
    if let Some(link) = bug_report_link {
        initial.push(encode(&ServerLinks {
            entries: vec![ServerLinkEntry {
                link_type: ServerLinkType::Known(VarInt(0)),
                link: link.to_owned(),
            }],
        })?);
    }
    initial.push(encode(&UpdateEnabledFeatures {
        features: vec![id("minecraft:vanilla")],
    })?);
    initial.push(encode(&SelectKnownPacksRequest {
        packs: known_packs.clone(),
    })?);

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

    let (resource_pack_push, resource_pack_required) = match pack {
        None => (None, false),
        Some(pack) => {
            let packet = ResourcePackPush {
                id: pack.id,
                url: pack.url.clone(),
                hash: BoundedString(pack.hash.clone()),
                required: pack.required,
                prompt: parse_prompt(&pack.prompt),
            };
            match encode(&packet) {
                Ok(bytes) => (Some(bytes), pack.required),
                Err(error) => {
                    // A hash longer than 40 characters is the reachable case: vanilla's
                    // packet constructor throws when a client connects. Plank refuses the
                    // pack at startup instead of failing every join.
                    warn!("Not offering the server resource pack: {error}");
                    (None, false)
                }
            }
        }
    };

    Ok(ConfigurationPlan {
        initial,
        known_packs,
        alternate_offers,
        registries,
        registries_with_data,
        resource_pack_push,
        resource_pack_required,
        finish: encode(&FinishConfiguration)?,
    })
}

/// Parses a `resource-pack-prompt` JSON text into a component, warning like vanilla's pack
/// info builder when it does not parse. Empty text means no prompt.
fn parse_prompt(raw: &str) -> Option<TextComponent> {
    if raw.is_empty() {
        return None;
    }
    let fail = |error: String| {
        warn!("Failed to parse resource pack prompt '{raw}': {error}");
        None
    };
    let value: serde_json::Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(error) => return fail(error.to_string()),
    };
    let Some(tag) = plank_nbt::from_json(&value) else {
        return fail("null is not a text component".to_owned());
    };
    match plank_protocol::text::from_nbt(&tag) {
        Ok(component) => Some(component),
        Err(error) => fail(error.to_string()),
    }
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
        let plan = build_plan("Plank", GameVersion::V26_3, None, None).unwrap();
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
        let plan = build_plan("Plank", GameVersion::V26_3, None, None).unwrap();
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
            let plan = build_plan("Plank", version, None, None).unwrap();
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
            let plan = build_plan("Plank", version, None, None).unwrap();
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
    fn plan_carries_the_resource_pack_push() {
        use plank_protocol::packets::configuration::ResourcePackPush;
        let pack = ServerResourcePack {
            id: uuid::Uuid::from_u128(7),
            url: "https://example.com/pack.zip".to_owned(),
            hash: "0123456789abcdef0123456789abcdef01234567".to_owned(),
            required: true,
            prompt: "{\"text\":\"hi\"}".to_owned(),
        };
        let plan = build_plan("Plank", GameVersion::V26_3, Some(&pack), None).unwrap();
        let push = plan.resource_pack_push.expect("push");
        assert!(plan.resource_pack_required);
        let (id, body) = split_packet_id(&push).unwrap();
        assert_eq!(id, cb::RESOURCE_PACK_PUSH);
        let decoded: ResourcePackPush = decode_exact(body).unwrap();
        assert_eq!(decoded.id, pack.id);
        assert_eq!(decoded.url, pack.url);
        assert_eq!(decoded.hash.0, pack.hash);
        assert!(decoded.required);
        assert_eq!(
            decoded.prompt,
            Some(TextComponent::text("hi")),
            "the JSON prompt parses to a component"
        );
        // Without a pack the plan pushes nothing and requires nothing.
        let plan = build_plan("Plank", GameVersion::V26_3, None, None).unwrap();
        assert!(plan.resource_pack_push.is_none());
        assert!(!plan.resource_pack_required);
        // An unparsable prompt is dropped, the pack still offered.
        let mut bad = pack.clone();
        bad.prompt = "not json".to_owned();
        let plan = build_plan("Plank", GameVersion::V26_3, Some(&bad), None).unwrap();
        let push = plan.resource_pack_push.unwrap();
        let (_, body) = split_packet_id(&push).unwrap();
        let decoded: ResourcePackPush = decode_exact(body).unwrap();
        assert_eq!(decoded.prompt, None);
    }

    #[test]
    fn plan_sends_the_bug_report_link_after_the_brand() {
        use plank_protocol::packets::configuration::{ServerLinkType, ServerLinks};
        let plan = build_plan(
            "Plank",
            GameVersion::V26_3,
            None,
            Some("https://example.com/bugs"),
        )
        .unwrap();
        assert_eq!(plan.initial.len(), 4);
        let (id, body) = split_packet_id(&plan.initial[1]).unwrap();
        assert_eq!(id, cb::SERVER_LINKS);
        let links: ServerLinks = decode_exact(body).unwrap();
        assert_eq!(links.entries.len(), 1);
        assert_eq!(links.entries[0].link, "https://example.com/bugs");
        assert_eq!(links.entries[0].link_type, ServerLinkType::Known(VarInt(0)));
    }

    #[test]
    fn each_26_4_client_is_offered_the_core_pack_of_its_own_release() {
        let plan = build_plan("Plank", GameVersion::V26_4, None, None).unwrap();
        let offered = |packet: &Bytes| {
            let (id, body) = split_packet_id(packet).unwrap();
            assert_eq!(id, cb::SELECT_KNOWN_PACKS);
            decode_exact::<SelectKnownPacksRequest>(body).unwrap().packs
        };
        // A 26.4.1 client (779) and a 26.4 one (778) each skip the registry contents because
        // the pack they are offered is the one they know.
        let (new, new_packs) = plan.opening(779);
        assert_eq!(offered(new.last().unwrap()), vec![core_pack("26.4.1")]);
        assert_eq!(new_packs, [core_pack("26.4.1")]);
        let (old, old_packs) = plan.opening(778);
        assert_eq!(offered(old.last().unwrap()), vec![core_pack("26.4")]);
        assert_eq!(old_packs, [core_pack("26.4")]);
        // Everything before the request is the same packets.
        assert_eq!(new.len(), old.len());
        assert_eq!(new[..new.len() - 1], old[..old.len() - 1]);
        // A protocol the mode does not accept never gets here; it falls back to the canonical.
        assert_eq!(plan.opening(1).1, [core_pack("26.4.1")]);
        // 26.3 has one release and no other offer.
        let plan = build_plan("Plank", GameVersion::V26_3, None, None).unwrap();
        assert!(plan.alternate_offers.is_empty());
        assert_eq!(plan.opening(777).1, [core_pack("26.3")]);
    }

    #[test]
    fn brand_payload_is_a_string() {
        let plan = build_plan("Plank", GameVersion::V26_3, None, None).unwrap();
        let (id, body) = split_packet_id(&plan.initial[0]).unwrap();
        assert_eq!(id, cb::CUSTOM_PAYLOAD);
        // "minecraft:brand" then String "Plank".
        assert!(body.ends_with(&[5, b'P', b'l', b'a', b'n', b'k']));
    }
}
