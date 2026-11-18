//! Player profiles (`profile`): codecs for [`plank_types::ResolvableProfile`].
//!
//! * Persistent form (`ResolvableProfile.CODEC`): a bare player name, or a map with either a
//!   complete profile (`id`, `name`, `properties`) or a partial one (each optional), plus the
//!   skin patch fields `texture`, `cape`, `elytra` and `model`. Properties are written as a list
//!   of `{name, value, signature?}` and also read from the legacy `{name: [values]}` map.
//! * Stream form: a boolean (complete or partial), the profile, then the skin patch.
//!
//! The text model's player object contents reuse these codecs.

use plank_types::text::{uuid_from_ints, uuid_to_ints};
use plank_types::{
    GameProfile, Identifier, ProfileBody, ProfileProperty, ResolvableProfile, SkinPatch,
};
use uuid::Uuid;

use crate::codec::{Codec, Error, MapReader, MapWriter, Result};
use crate::ops::Ops;
use crate::wire::{MAX_STRING, Reader, Wire, Writer};

/// Maximum characters of a player name.
pub const MAX_NAME: usize = 16;
/// Maximum number of profile properties.
pub const MAX_PROPERTIES: usize = 16;

/// `ExtraCodecs.PLAYER_NAME`: at most 16 characters, none of them a control character, a
/// space or outside ASCII.
fn check_name(name: &str) -> Result<()> {
    if name.encode_utf16().count() > MAX_NAME {
        return Err(Error::invalid(format!(
            "String \"{name}\" is too long: {} > {MAX_NAME}",
            name.encode_utf16().count()
        )));
    }
    if name.encode_utf16().any(|c| c <= 32 || c >= 127) {
        return Err(Error::invalid(format!(
            "Player name contained disallowed characters: '{name}'"
        )));
    }
    Ok(())
}

fn decode_name<O: Ops>(ops: &O, value: &O::Value) -> Result<String> {
    let name = String::decode(ops, value)?;
    check_name(&name)?;
    Ok(name)
}

/// `UUIDUtil.CODEC`: four ints.
pub fn encode_uuid<O: Ops>(ops: &O, uuid: Uuid) -> O::Value {
    ops.create_int_array(uuid_to_ints(uuid).to_vec())
}

/// `UUIDUtil.CODEC`: four ints (an int array or a list of numbers).
pub fn decode_uuid<O: Ops>(ops: &O, value: &O::Value) -> Result<Uuid> {
    let ints = ops
        .get_int_array(value)
        .ok_or_else(|| Error::invalid("expected a UUID"))?;
    let ints: [i32; 4] = ints
        .try_into()
        .map_err(|v: Vec<i32>| Error::invalid(format!("Input is not a list of 4 ints: {v:?}")))?;
    Ok(uuid_from_ints(ints))
}

fn check_len(text: &str, max: usize, what: &str) -> Result<()> {
    let len = text.encode_utf16().count();
    if len > max {
        return Err(Error::invalid(format!(
            "{what}: string too long: {len} > {max}"
        )));
    }
    Ok(())
}

fn encode_property<O: Ops>(ops: &O, p: &ProfileProperty) -> Result<O::Value> {
    check_len(&p.name, 64, "name")?;
    check_len(&p.value, MAX_STRING, "value")?;
    let mut w = MapWriter::new(ops);
    w.req("name", &p.name)?;
    w.req("value", &p.value)?;
    if let Some(signature) = &p.signature {
        check_len(signature, 1024, "signature")?;
        w.req("signature", signature)?;
    }
    Ok(w.finish())
}

fn decode_property<O: Ops>(ops: &O, value: &O::Value) -> Result<ProfileProperty> {
    let r = MapReader::new(ops, value)?;
    let property = ProfileProperty {
        name: r.req("name")?,
        value: r.req("value")?,
        signature: r.opt("signature")?,
    };
    check_len(&property.name, 64, "name")?;
    check_len(&property.value, MAX_STRING, "value")?;
    if let Some(signature) = &property.signature {
        check_len(signature, 1024, "signature")?;
    }
    Ok(property)
}

/// Groups properties by name in first-seen order, like the multimap vanilla stores them in.
fn group_properties(properties: &[ProfileProperty]) -> Vec<ProfileProperty> {
    let mut names: Vec<String> = Vec::new();
    for p in properties {
        if !names.contains(&p.name) {
            names.push(p.name.clone());
        }
    }
    let mut out = Vec::with_capacity(properties.len());
    for name in names {
        out.extend(properties.iter().filter(|p| p.name == name).cloned());
    }
    out
}

/// `ExtraCodecs.PROPERTY_MAP`.
fn encode_properties<O: Ops>(ops: &O, properties: &[ProfileProperty]) -> Result<O::Value> {
    let items = properties
        .iter()
        .map(|p| encode_property(ops, p))
        .collect::<Result<Vec<_>>>()?;
    Ok(ops.create_list(items))
}

fn decode_properties<O: Ops>(ops: &O, value: &O::Value) -> Result<Vec<ProfileProperty>> {
    if let Some(entries) = ops.get_map(value) {
        if entries.len() > MAX_PROPERTIES {
            return Err(Error::invalid(format!(
                "Cannot have more than 16 properties, but was {}",
                entries.len()
            )));
        }
        let mut out = Vec::new();
        for (name, values) in entries {
            for value in Vec::<String>::decode(ops, values).map_err(|e| e.at(name))? {
                out.push(ProfileProperty {
                    name: name.to_owned(),
                    value,
                    signature: None,
                });
            }
        }
        return Ok(group_properties(&out));
    }
    let items = ops
        .get_list(value)
        .ok_or_else(|| Error::invalid("expected a property map or list"))?;
    if items.len() > MAX_PROPERTIES {
        return Err(Error::invalid(format!(
            "list of {} elements, expected 0..={MAX_PROPERTIES}",
            items.len()
        )));
    }
    let list = items
        .iter()
        .map(|item| decode_property(ops, item))
        .collect::<Result<Vec<_>>>()?;
    Ok(group_properties(&list))
}

fn encode_skin<O: Ops>(skin: &SkinPatch, w: &mut MapWriter<'_, O>) -> Result<()> {
    w.opt("texture", &skin.texture)?;
    w.opt("cape", &skin.cape)?;
    w.opt("elytra", &skin.elytra)?;
    if let Some(slim) = skin.slim {
        let ops = w.ops();
        w.raw(
            "model",
            ops.create_string(if slim { "slim" } else { "wide" }),
        );
    }
    Ok(())
}

fn decode_skin<O: Ops>(r: &MapReader<'_, '_, O>) -> Result<SkinPatch> {
    let slim = match r.opt::<String>("model")?.as_deref() {
        None => None,
        Some("slim") => Some(true),
        Some("wide") => Some(false),
        Some(other) => {
            return Err(Error::invalid(format!("unknown element name: {other}")).at("model"));
        }
    };
    Ok(SkinPatch {
        texture: r.opt("texture")?,
        cape: r.opt("cape")?,
        elytra: r.opt("elytra")?,
        slim,
    })
}

/// Writes the profile fields of a [`ResolvableProfile`] into a record (the map form, used by
/// the `profile` component and the text model's player sprites).
pub fn encode_profile_fields<O: Ops>(
    profile: &ResolvableProfile,
    w: &mut MapWriter<'_, O>,
) -> Result<()> {
    let ops = w.ops();
    match &profile.body {
        ProfileBody::Complete(game) => {
            w.raw("id", encode_uuid(ops, game.id));
            check_name(&game.name).map_err(|e| e.at("name"))?;
            w.req("name", &game.name)?;
            if !game.properties.is_empty() {
                w.raw("properties", encode_properties(ops, &game.properties)?);
            }
        }
        ProfileBody::Partial {
            name,
            id,
            properties,
        } => {
            if let Some(name) = name {
                check_name(name).map_err(|e| e.at("name"))?;
                w.req("name", name)?;
            }
            if let Some(id) = id {
                w.raw("id", encode_uuid(ops, *id));
            }
            if !properties.is_empty() {
                w.raw("properties", encode_properties(ops, properties)?);
            }
        }
    }
    encode_skin(&profile.skin, w)
}

/// Reads a [`ResolvableProfile`]: a bare player name or the map form.
pub fn decode_profile<O: Ops>(ops: &O, value: &O::Value) -> Result<ResolvableProfile> {
    if ops.get_string(value).is_some() {
        return decode_name(ops, value).map(ResolvableProfile::named);
    }
    let r = MapReader::new(ops, value)?;
    let properties = || -> Result<Vec<ProfileProperty>> {
        r.get("properties")
            .map(|v| decode_properties(ops, v).map_err(|e| e.at("properties")))
            .transpose()
            .map(Option::unwrap_or_default)
    };
    let complete = || -> Result<GameProfile> {
        let id = r.get("id").ok_or_else(|| Error::invalid("no key id"))?;
        let name = r.get("name").ok_or_else(|| Error::invalid("no key name"))?;
        Ok(GameProfile {
            id: decode_uuid(ops, id)?,
            name: decode_name(ops, name)?,
            properties: properties()?,
        })
    };
    let body = match complete() {
        Ok(game) => ProfileBody::Complete(game),
        Err(_) => ProfileBody::Partial {
            name: r
                .get("name")
                .map(|v| decode_name(ops, v).map_err(|e| e.at("name")))
                .transpose()?,
            id: r
                .get("id")
                .map(|v| decode_uuid(ops, v).map_err(|e| e.at("id")))
                .transpose()?,
            properties: properties()?,
        },
    };
    Ok(ResolvableProfile {
        body,
        skin: decode_skin(&r)?,
    })
}

impl Codec for ResolvableProfile {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let mut w = MapWriter::new(ops);
        encode_profile_fields(self, &mut w)?;
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        decode_profile(ops, value)
    }
}

// =============================================================================================
// Stream form
// =============================================================================================

fn write_uuid(uuid: Uuid, w: &mut Writer<'_>) {
    let (high, low) = uuid.as_u64_pair();
    w.i64(high.cast_signed());
    w.i64(low.cast_signed());
}

fn read_uuid(r: &mut Reader<'_>) -> Result<Uuid> {
    let high = r.i64()?.cast_unsigned();
    let low = r.i64()?.cast_unsigned();
    Ok(Uuid::from_u64_pair(high, low))
}

/// `ByteBufCodecs.GAME_PROFILE_PROPERTIES`.
fn write_properties(properties: &[ProfileProperty], w: &mut Writer<'_>) -> Result<()> {
    if properties.len() > MAX_PROPERTIES {
        return Err(Error::invalid("too many profile properties"));
    }
    w.length(properties.len())?;
    for p in properties {
        w.string(&p.name, 64)?;
        w.string(&p.value, MAX_STRING)?;
        w.bool(p.signature.is_some());
        if let Some(signature) = &p.signature {
            w.string(signature, 1024)?;
        }
    }
    Ok(())
}

fn read_properties(r: &mut Reader<'_>) -> Result<Vec<ProfileProperty>> {
    let n = r.length()?;
    if n > MAX_PROPERTIES {
        return Err(Error::invalid(format!(
            "{n} elements exceed the limit of {MAX_PROPERTIES}"
        )));
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let name = r.string(64)?;
        let value = r.string(MAX_STRING)?;
        let signature = if r.bool()? {
            Some(r.string(1024)?)
        } else {
            None
        };
        out.push(ProfileProperty {
            name,
            value,
            signature,
        });
    }
    Ok(group_properties(&out))
}

fn write_opt_id(id: Option<&Identifier>, w: &mut Writer<'_>) -> Result<()> {
    w.bool(id.is_some());
    match id {
        Some(id) => w.identifier(id),
        None => Ok(()),
    }
}

fn read_opt_id(r: &mut Reader<'_>) -> Result<Option<Identifier>> {
    if r.bool()? {
        r.identifier().map(Some)
    } else {
        Ok(None)
    }
}

impl Wire for ResolvableProfile {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        match &self.body {
            ProfileBody::Complete(game) => {
                w.bool(true);
                write_uuid(game.id, w);
                w.string(&game.name, MAX_NAME)?;
                write_properties(&game.properties, w)?;
            }
            ProfileBody::Partial {
                name,
                id,
                properties,
            } => {
                w.bool(false);
                w.bool(name.is_some());
                if let Some(name) = name {
                    w.string(name, MAX_NAME)?;
                }
                w.bool(id.is_some());
                if let Some(id) = id {
                    write_uuid(*id, w);
                }
                write_properties(properties, w)?;
            }
        }
        write_opt_id(self.skin.texture.as_ref(), w)?;
        write_opt_id(self.skin.cape.as_ref(), w)?;
        write_opt_id(self.skin.elytra.as_ref(), w)?;
        w.bool(self.skin.slim.is_some());
        if let Some(slim) = self.skin.slim {
            w.bool(slim);
        }
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let body = if r.bool()? {
            ProfileBody::Complete(GameProfile {
                id: read_uuid(r)?,
                name: r.string(MAX_NAME)?,
                properties: read_properties(r)?,
            })
        } else {
            let name = if r.bool()? {
                Some(r.string(MAX_NAME)?)
            } else {
                None
            };
            let id = if r.bool()? { Some(read_uuid(r)?) } else { None };
            ProfileBody::Partial {
                name,
                id,
                properties: read_properties(r)?,
            }
        };
        let skin = SkinPatch {
            texture: read_opt_id(r)?,
            cape: read_opt_id(r)?,
            elytra: read_opt_id(r)?,
            slim: if r.bool()? { Some(r.bool()?) } else { None },
        };
        Ok(Self { body, skin })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::deep::tests::round_trip;
    use crate::ops::JsonOps;
    use serde_json::json;

    #[test]
    fn profiles_round_trip() {
        let named = ResolvableProfile::decode(&JsonOps, &json!("Notch")).unwrap();
        assert!(named.is_dynamic());
        assert_eq!(named.encode(&JsonOps).ok(), Some(json!({"name": "Notch"})));
        let complete = round_trip::<ResolvableProfile>(&json!({
            "id": [1, 2, 3, 4], "name": "Notch",
            "properties": [{"name": "textures", "value": "abc", "signature": "sig"}],
            "model": "slim"
        }));
        assert!(matches!(complete.body, ProfileBody::Complete(_)));
        let partial =
            round_trip::<ResolvableProfile>(&json!({"id": [1, 2, 3, 4], "texture": "minecraft:x"}));
        assert!(partial.is_dynamic());
        // The legacy property map form.
        let legacy = ResolvableProfile::decode(
            &JsonOps,
            &json!({"name": "a", "properties": {"textures": ["v1", "v2"]}}),
        )
        .unwrap();
        assert_eq!(
            legacy.encode(&JsonOps).ok(),
            Some(json!({"name": "a", "properties": [
                {"name": "textures", "value": "v1"}, {"name": "textures", "value": "v2"}
            ]}))
        );
        assert!(ResolvableProfile::decode(&JsonOps, &json!("bad name")).is_err());
        assert!(ResolvableProfile::decode(&JsonOps, &json!("seventeen_chars_x")).is_err());
    }
}
