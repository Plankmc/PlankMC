//! Packet definitions, one module per connection state.
//!
//! Field order and types mirror the vanilla stream codecs exactly; each struct documents its
//! layout through its field types. Ids come from the generated [`crate::ids`] tables.
//!
//! Only the packets Plank currently needs are defined. Unknown serverbound packets are
//! surfaced as [`Unknown`] by the per-state `decode` functions so the application can ignore
//! them instead of disconnecting.

pub mod configuration;
pub mod handshake;
pub mod login;
pub mod play;
pub mod status;

/// A serverbound packet whose id Plank does not handle yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unknown {
    /// Packet id.
    pub id: i32,
    /// Raw body.
    pub body: Vec<u8>,
}

/// Generates a serverbound enum with a `decode(id, body)` constructor that requires each body
/// to be consumed exactly.
macro_rules! serverbound_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident { $($variant:ident($ty:ty)),* $(,)? }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq)]
        #[allow(missing_docs)] // variants are named after their packet types
        pub enum $name {
            $($variant($ty),)*
            /// A packet Plank does not handle yet.
            Unknown($crate::packets::Unknown),
        }

        impl $name {
            /// Decodes a packet body given its id.
            pub fn decode(id: i32, body: &[u8]) -> Result<Self, $crate::DecodeError> {
                $(
                    if id == <$ty as $crate::Packet>::ID {
                        return $crate::decode_exact::<$ty>(body).map(Self::$variant);
                    }
                )*
                Ok(Self::Unknown($crate::packets::Unknown { id, body: body.to_vec() }))
            }

            /// Decodes a whole packet (`VarInt id` + body).
            pub fn decode_packet(packet: &[u8]) -> Result<Self, $crate::DecodeError> {
                let (id, body) = $crate::frame::split_packet_id(packet)?;
                Self::decode(id, body)
            }
        }
    };
}

pub(crate) use serverbound_enum;
