//! The configuration phase content: what vanilla's `SynchronizeRegistriesTask` sends.

use bytes::Bytes;
use plank_data::registry::SYNCED_REGISTRIES;
use plank_data::tags::NETWORK_TAGS;
use plank_data::version;
use plank_ports::ConfigurationPlan;
use plank_protocol::packets::configuration::{
    CustomPayload, FinishConfiguration, KnownPack, RegistryData, RegistryEntry, RegistryTags,
    SelectKnownPacksRequest, TagEntries, UpdateEnabledFeatures, UpdateTags,
};
use plank_protocol::types::{RawBytes, VarInt};
use plank_protocol::{Encode, EncodeError, Packet, encode_packet};
use plank_types::Identifier;

/// The vanilla core data pack, which every vanilla client of the same version knows.
pub fn core_pack() -> KnownPack {
    KnownPack {
        namespace: "minecraft".into(),
        id: "core".into(),
        version: version::NAME.into(),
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
pub fn build_plan(brand: &str) -> Result<ConfigurationPlan, EncodeError> {
    let mut brand_data = Vec::new();
    brand.encode(&mut brand_data)?;

    let known_packs = vec![core_pack()];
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

    let mut registries = Vec::with_capacity(SYNCED_REGISTRIES.len() + 1);
    for registry in SYNCED_REGISTRIES {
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
    registries.push(encode(&update_tags())?);

    Ok(ConfigurationPlan {
        initial,
        known_packs,
        registries,
        finish: encode(&FinishConfiguration)?,
    })
}

/// Every network tag, as sent by vanilla's `TagNetworkSerialization`.
pub fn update_tags() -> UpdateTags {
    UpdateTags {
        registries: NETWORK_TAGS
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
    use plank_protocol::frame::split_packet_id;
    use plank_protocol::ids::configuration::clientbound as cb;

    #[test]
    fn plan_sends_every_synced_registry_then_tags() {
        let plan = build_plan("Plank").unwrap();
        assert_eq!(plan.initial.len(), 3);
        assert_eq!(plan.registries.len(), SYNCED_REGISTRIES.len() + 1);
        let ids: Vec<i32> = plan
            .registries
            .iter()
            .map(|p| split_packet_id(p).unwrap().0)
            .collect();
        assert!(
            ids[..SYNCED_REGISTRIES.len()]
                .iter()
                .all(|&i| i == cb::REGISTRY_DATA)
        );
        assert_eq!(*ids.last().unwrap(), cb::UPDATE_TAGS);
        assert_eq!(
            split_packet_id(&plan.finish).unwrap().0,
            cb::FINISH_CONFIGURATION
        );
    }

    #[test]
    fn brand_payload_is_a_string() {
        let plan = build_plan("Plank").unwrap();
        let (id, body) = split_packet_id(&plan.initial[0]).unwrap();
        assert_eq!(id, cb::CUSTOM_PAYLOAD);
        // "minecraft:brand" then String "Plank".
        assert!(body.ends_with(&[5, b'P', b'l', b'a', b'n', b'k']));
    }
}
