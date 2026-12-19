//! The NBT value model.

use crate::Compound;

/// The type of an NBT tag. Discriminants are the on-wire type ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
#[allow(missing_docs)] // one variant per NBT type, named as in the specification
pub enum TagType {
    End = 0,
    Byte = 1,
    Short = 2,
    Int = 3,
    Long = 4,
    Float = 5,
    Double = 6,
    ByteArray = 7,
    String = 8,
    List = 9,
    Compound = 10,
    IntArray = 11,
    LongArray = 12,
}

impl TagType {
    /// Parses an on-wire type id.
    pub const fn from_id(id: u8) -> Option<Self> {
        Some(match id {
            0 => Self::End,
            1 => Self::Byte,
            2 => Self::Short,
            3 => Self::Int,
            4 => Self::Long,
            5 => Self::Float,
            6 => Self::Double,
            7 => Self::ByteArray,
            8 => Self::String,
            9 => Self::List,
            10 => Self::Compound,
            11 => Self::IntArray,
            12 => Self::LongArray,
            _ => return None,
        })
    }

    /// The on-wire type id.
    pub const fn id(self) -> u8 {
        self as u8
    }
}

/// An NBT value.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)] // one variant per NBT type, named as in the specification
pub enum Tag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<i8>),
    String(String),
    /// A list. All elements must have the same type when encoded.
    List(Vec<Tag>),
    Compound(Compound),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl Tag {
    /// The type of this value.
    pub const fn tag_type(&self) -> TagType {
        match self {
            Self::Byte(_) => TagType::Byte,
            Self::Short(_) => TagType::Short,
            Self::Int(_) => TagType::Int,
            Self::Long(_) => TagType::Long,
            Self::Float(_) => TagType::Float,
            Self::Double(_) => TagType::Double,
            Self::ByteArray(_) => TagType::ByteArray,
            Self::String(_) => TagType::String,
            Self::List(_) => TagType::List,
            Self::Compound(_) => TagType::Compound,
            Self::IntArray(_) => TagType::IntArray,
            Self::LongArray(_) => TagType::LongArray,
        }
    }

    /// Returns the compound if this is one.
    pub const fn as_compound(&self) -> Option<&Compound> {
        match self {
            Self::Compound(c) => Some(c),
            _ => None,
        }
    }

    /// Returns the string if this is one.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    /// Returns the value as `i64` if this is any integer type.
    pub const fn as_i64(&self) -> Option<i64> {
        match *self {
            Self::Byte(v) => Some(v as i64),
            Self::Short(v) => Some(v as i64),
            Self::Int(v) => Some(v as i64),
            Self::Long(v) => Some(v),
            _ => None,
        }
    }

    /// Whether this is one of the six numeric types (Java's `NumericTag`).
    pub const fn is_numeric(&self) -> bool {
        matches!(
            self,
            Self::Byte(_)
                | Self::Short(_)
                | Self::Int(_)
                | Self::Long(_)
                | Self::Float(_)
                | Self::Double(_)
        )
    }

    // The lenient conversions below follow the official `NumericTag.xxxValue()` exactly, because
    // saved data written by vanilla, Paper or hand-edited tools may store a field with any numeric
    // type and vanilla reads it anyway:
    //
    // * integer narrowing keeps the low bits (`(byte) (v & 0xFF)`), which is Rust's `as`;
    // * `Float`/`Double` to `int`, `short` and `byte` go through `Mth.floor`, i.e. `(int)
    //   Math.floor(v)`: floor first, then a saturating cast that maps NaN to 0 (Rust's `as`
    //   from a float saturates the same way), then integer narrowing;
    // * `Float` to `long` truncates toward zero (`(long) v`) while `Double` to `long` floors
    //   (`(long) Math.floor(v)`), an asymmetry vanilla really has (`FloatTag.longValue`,
    //   `DoubleTag.longValue`);
    // * conversions to `float`/`double` round to nearest, like Java's casts.
    //
    // Every conversion returns `None` for a non-numeric tag.

    /// Java's `NumericTag.byteValue()`; `None` if the tag is not numeric.
    #[allow(clippy::cast_possible_truncation)] // Java narrowing keeps the low bits
    pub fn to_byte(&self) -> Option<i8> {
        Some(match *self {
            Self::Byte(v) => v,
            Self::Short(v) => v as i8,
            Self::Int(v) => v as i8,
            Self::Long(v) => v as i8,
            Self::Float(_) | Self::Double(_) => self.to_int()? as i8,
            _ => return None,
        })
    }

    /// Java's `NumericTag.shortValue()`; `None` if the tag is not numeric.
    #[allow(clippy::cast_possible_truncation)] // Java narrowing keeps the low bits
    pub fn to_short(&self) -> Option<i16> {
        Some(match *self {
            Self::Byte(v) => i16::from(v),
            Self::Short(v) => v,
            Self::Int(v) => v as i16,
            Self::Long(v) => v as i16,
            Self::Float(_) | Self::Double(_) => self.to_int()? as i16,
            _ => return None,
        })
    }

    /// Java's `NumericTag.intValue()`; `None` if the tag is not numeric.
    #[allow(clippy::cast_possible_truncation)] // Java narrowing / saturating float casts
    pub fn to_int(&self) -> Option<i32> {
        Some(match *self {
            Self::Byte(v) => i32::from(v),
            Self::Short(v) => i32::from(v),
            Self::Int(v) => v,
            Self::Long(v) => v as i32,
            Self::Float(v) => v.floor() as i32,
            Self::Double(v) => v.floor() as i32,
            _ => return None,
        })
    }

    /// Java's `NumericTag.longValue()`; `None` if the tag is not numeric.
    #[allow(clippy::cast_possible_truncation)] // saturating float casts, as in Java
    pub fn to_long(&self) -> Option<i64> {
        Some(match *self {
            Self::Byte(v) => i64::from(v),
            Self::Short(v) => i64::from(v),
            Self::Int(v) => i64::from(v),
            Self::Long(v) => v,
            // `(long) value`: truncation toward zero, not floor.
            Self::Float(v) => v as i64,
            Self::Double(v) => v.floor() as i64,
            _ => return None,
        })
    }

    /// Java's `NumericTag.floatValue()`; `None` if the tag is not numeric.
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)] // Java's casts
    pub fn to_float(&self) -> Option<f32> {
        Some(match *self {
            Self::Byte(v) => f32::from(v),
            Self::Short(v) => f32::from(v),
            Self::Int(v) => v as f32,
            Self::Long(v) => v as f32,
            Self::Float(v) => v,
            Self::Double(v) => v as f32,
            _ => return None,
        })
    }

    /// Java's `NumericTag.doubleValue()`; `None` if the tag is not numeric.
    #[allow(clippy::cast_precision_loss)] // Java's `(double) long`
    pub fn to_double(&self) -> Option<f64> {
        Some(match *self {
            Self::Byte(v) => f64::from(v),
            Self::Short(v) => f64::from(v),
            Self::Int(v) => f64::from(v),
            Self::Long(v) => v as f64,
            Self::Float(v) => f64::from(v),
            Self::Double(v) => v,
            _ => return None,
        })
    }

    /// Java's `NumericTag.asBoolean()`: `byteValue() != 0`, so an `Int` of 256 is `false`.
    pub fn to_bool(&self) -> Option<bool> {
        self.to_byte().map(|v| v != 0)
    }
}

impl From<bool> for Tag {
    fn from(v: bool) -> Self {
        Self::Byte(i8::from(v))
    }
}

macro_rules! impl_from {
    ($($ty:ty => $variant:ident),* $(,)?) => {
        $(impl From<$ty> for Tag {
            fn from(v: $ty) -> Self {
                Self::$variant(v)
            }
        })*
    };
}

impl_from! {
    i8 => Byte,
    i16 => Short,
    i32 => Int,
    i64 => Long,
    f32 => Float,
    f64 => Double,
    String => String,
    Compound => Compound,
    Vec<i32> => IntArray,
    Vec<i64> => LongArray,
}

impl From<&str> for Tag {
    fn from(v: &str) -> Self {
        Self::String(v.to_owned())
    }
}
