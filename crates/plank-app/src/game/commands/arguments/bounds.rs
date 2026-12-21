//! Number ranges (`n`, `n..`, `..m`, `n..m`): vanilla's `MinMaxBounds` and the `int_range` /
//! `float_range` arguments. Selector options (`distance`, `level`, `x_rotation`, ...) use
//! them too.

use plank_brigadier::{
    ArgumentType, ArgumentValue, ArgumentWire, CommandSyntaxError, StringReader, built_in,
};

use super::command_error;
use crate::game::commands::CommandSource;

/// Reads one bound: the longest run of digits, `-` and `.` (not the `..` separator).
fn read_number<T>(
    input: &mut StringReader,
    convert: fn(&str) -> Option<T>,
    invalid: fn(&str) -> CommandSyntaxError,
) -> Result<Option<T>, CommandSyntaxError> {
    let scan_begin = input.cursor();
    loop {
        if !input.can_read() || !is_allowed_input_char(input) {
            break;
        }
        input.skip();
    }
    let scanned = input.substring(scan_begin, input.cursor());
    if scanned.is_empty() {
        return Ok(None);
    }
    convert(&scanned)
        .map(Some)
        .ok_or_else(|| invalid(&scanned).with_context(input))
}

fn is_allowed_input_char(reader: &StringReader) -> bool {
    let unit = reader.peek();
    if (0x30..=0x39).contains(&unit) || unit == u16::from(b'-') {
        return true;
    }
    unit == u16::from(b'.') && (!reader.can_read_length(2) || reader.peek_at(1) != u16::from(b'.'))
}

/// `MinMaxBounds.Bounds.fromReader`: every error is reported at the start of the range.
fn read_bounds<T: Copy>(
    reader: &mut StringReader,
    convert: fn(&str) -> Option<T>,
    invalid: fn(&str) -> CommandSyntaxError,
) -> Result<(Option<T>, Option<T>), CommandSyntaxError> {
    if !reader.can_read() {
        return Err(command_error("argument.range.empty", Vec::new()).with_context(reader));
    }
    let start = reader.cursor();
    let result = (|| {
        let min = read_number(reader, convert, invalid)?;
        let max = if reader.can_read_length(2)
            && reader.peek() == u16::from(b'.')
            && reader.peek_at(1) == u16::from(b'.')
        {
            reader.skip();
            reader.skip();
            read_number(reader, convert, invalid)?
        } else {
            min
        };
        if min.is_none() && max.is_none() {
            return Err(command_error("argument.range.empty", Vec::new()).with_context(reader));
        }
        Ok((min, max))
    })();
    result.map_err(|error| {
        reader.set_cursor(start);
        error.with_input(reader.string(), start)
    })
}

fn swapped(reader: &mut StringReader, start: usize) -> CommandSyntaxError {
    reader.set_cursor(start);
    command_error("argument.range.swapped", Vec::new()).with_context(reader)
}

/// An integer range (`MinMaxBounds.Ints`); both ends inclusive, either may be open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IntBounds {
    /// Lower bound.
    pub min: Option<i32>,
    /// Upper bound.
    pub max: Option<i32>,
}

impl IntBounds {
    /// Parses a range (`MinMaxBounds.Ints.fromReader`).
    pub fn parse(reader: &mut StringReader) -> Result<Self, CommandSyntaxError> {
        let start = reader.cursor();
        let (min, max) = read_bounds(
            reader,
            |s| s.parse::<i32>().ok(),
            built_in::reader_invalid_int,
        )?;
        if let (Some(min), Some(max)) = (min, max)
            && min > max
        {
            return Err(swapped(reader, start));
        }
        Ok(Self { min, max })
    }

    /// Whether `value` is in the range.
    pub fn matches(&self, value: i32) -> bool {
        self.min.is_none_or(|min| min <= value) && self.max.is_none_or(|max| max >= value)
    }

    /// Whether a squared value is in the squared range (`matchesSqr`).
    pub fn matches_sqr(&self, value_sqr: i64) -> bool {
        let square = |v: i32| i64::from(v) * i64::from(v);
        self.min.is_none_or(|min| square(min) <= value_sqr)
            && self.max.is_none_or(|max| square(max) >= value_sqr)
    }
}

/// A floating-point range (`MinMaxBounds.Doubles`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DoubleBounds {
    /// Lower bound.
    pub min: Option<f64>,
    /// Upper bound.
    pub max: Option<f64>,
}

impl DoubleBounds {
    /// Parses a range (`MinMaxBounds.Doubles.fromReader`).
    pub fn parse(reader: &mut StringReader) -> Result<Self, CommandSyntaxError> {
        let start = reader.cursor();
        let (min, max) = read_bounds(
            reader,
            |s| s.parse::<f64>().ok(),
            built_in::reader_invalid_double,
        )?;
        if let (Some(min), Some(max)) = (min, max)
            && min > max
        {
            return Err(swapped(reader, start));
        }
        Ok(Self { min, max })
    }

    /// Whether `value` is in the range.
    pub fn matches(&self, value: f64) -> bool {
        !self.min.is_some_and(|min| min > value) && !self.max.is_some_and(|max| max < value)
    }

    /// Whether a squared value is in the squared range (`matchesSqr`, used for distances).
    pub fn matches_sqr(&self, value_sqr: f64) -> bool {
        !self.min.is_some_and(|min| min * min > value_sqr)
            && !self.max.is_some_and(|max| max * max < value_sqr)
    }
}

/// A rotation range in degrees (`MinMaxBounds.FloatDegrees`); not checked for swapped ends
/// (rotation ranges wrap).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FloatDegrees {
    /// Lower bound.
    pub min: Option<f32>,
    /// Upper bound.
    pub max: Option<f32>,
}

impl FloatDegrees {
    /// Parses a range (`MinMaxBounds.FloatDegrees.fromReader`).
    pub fn parse(reader: &mut StringReader) -> Result<Self, CommandSyntaxError> {
        let (min, max) = read_bounds(
            reader,
            |s| s.parse::<f32>().ok(),
            built_in::reader_invalid_float,
        )?;
        Ok(Self { min, max })
    }
}

/// `int_range` (`RangeArgument.intRange()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IntRangeArgument;

impl ArgumentType<CommandSource> for IntRangeArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        IntBounds::parse(reader).map(ArgumentValue::new)
    }

    fn examples(&self) -> Vec<String> {
        ["0..5", "0", "-5", "-100..", "..100"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:int_range"))
    }
}

/// `float_range` (`RangeArgument.floatRange()`); the value is a [`DoubleBounds`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FloatRangeArgument;

impl ArgumentType<CommandSource> for FloatRangeArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        DoubleBounds::parse(reader).map(ArgumentValue::new)
    }

    fn examples(&self) -> Vec<String> {
        ["0..5.2", "0", "-5.4", "-100.76..", "..100"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:float_range"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{failure, value};
    use super::*;

    #[test]
    fn int_ranges() {
        let parse = |input: &str| value::<IntBounds, _>(&IntRangeArgument, input);
        assert_eq!(
            parse("5"),
            IntBounds {
                min: Some(5),
                max: Some(5)
            }
        );
        assert_eq!(
            parse("1..5"),
            IntBounds {
                min: Some(1),
                max: Some(5)
            }
        );
        assert_eq!(
            parse("..5"),
            IntBounds {
                min: None,
                max: Some(5)
            }
        );
        assert_eq!(
            parse("-3.."),
            IntBounds {
                min: Some(-3),
                max: None
            }
        );
        assert!(parse("1..5").matches(5));
        assert!(!parse("1..5").matches(6));
        assert!(parse("..2").matches_sqr(4));
        assert!(!parse("..2").matches_sqr(5));
        for example in IntRangeArgument.examples() {
            value::<IntBounds, _>(&IntRangeArgument, &example);
        }
    }

    #[test]
    fn int_range_errors_point_at_the_start() {
        assert_eq!(
            failure(&IntRangeArgument, ""),
            ("argument.range.empty".into(), vec![], Some(0))
        );
        assert_eq!(
            failure(&IntRangeArgument, ".."),
            ("argument.range.empty".into(), vec![], Some(0))
        );
        assert_eq!(
            failure(&IntRangeArgument, "5..1"),
            ("argument.range.swapped".into(), vec![], Some(0))
        );
        assert_eq!(
            failure(&IntRangeArgument, "1.5"),
            ("parsing.int.invalid".into(), vec!["1.5".into()], Some(0))
        );
        assert_eq!(
            failure(&IntRangeArgument, "1-2"),
            ("parsing.int.invalid".into(), vec!["1-2".into()], Some(0))
        );
        // `1..` followed by a non-number is an open range ending before the `x`.
        let (value, cursor) = super::super::test_support::parse_with(
            &IntRangeArgument,
            &super::super::test_support::console(),
            "1..x",
        )
        .unwrap();
        assert_eq!(
            value.downcast_ref::<IntBounds>(),
            Some(&IntBounds {
                min: Some(1),
                max: None
            })
        );
        assert_eq!(cursor, 3);
    }

    #[test]
    fn double_ranges() {
        let parse = |input: &str| value::<DoubleBounds, _>(&FloatRangeArgument, input);
        assert_eq!(
            parse("0..5.2"),
            DoubleBounds {
                min: Some(0.0),
                max: Some(5.2)
            }
        );
        assert_eq!(
            parse("1."),
            DoubleBounds {
                min: Some(1.0),
                max: Some(1.0)
            }
        );
        assert_eq!(
            parse(".5.."),
            DoubleBounds {
                min: Some(0.5),
                max: None
            }
        );
        assert!(parse("..10").matches_sqr(100.0));
        assert!(!parse("..10").matches_sqr(100.1));
        assert_eq!(
            failure(&FloatRangeArgument, "-"),
            ("parsing.double.invalid".into(), vec!["-".into()], Some(0))
        );
        for example in FloatRangeArgument.examples() {
            value::<DoubleBounds, _>(&FloatRangeArgument, &example);
        }
    }

    fn panicking_convert(_text: &str) -> Option<i32> {
        panic!("the converter must not run on empty text")
    }

    #[test]
    fn read_number_scans_and_stops() {
        use plank_brigadier::built_in;
        // Empty scanned text yields no value and never calls the converter.
        let mut reader = StringReader::new("..5");
        assert_eq!(
            read_number(&mut reader, panicking_convert, built_in::reader_invalid_int).unwrap(),
            None
        );
        assert_eq!(reader.cursor(), 0);
        let mut reader = StringReader::new(" 5");
        assert_eq!(
            read_number(&mut reader, panicking_convert, built_in::reader_invalid_int).unwrap(),
            None
        );
        assert_eq!(reader.cursor(), 0);
        // The scan stops at the first disallowed character.
        let mut reader = StringReader::new("12x");
        assert_eq!(
            read_number(
                &mut reader,
                |text| text.parse::<i32>().ok(),
                built_in::reader_invalid_int
            )
            .unwrap(),
            Some(12)
        );
        assert_eq!(reader.cursor(), 2);
        // A dot followed by a dot is the range separator, not a number part.
        let mut reader = StringReader::new("1..5");
        assert_eq!(
            read_number(
                &mut reader,
                |text| text.parse::<i32>().ok(),
                built_in::reader_invalid_int
            )
            .unwrap(),
            Some(1)
        );
        assert_eq!(reader.cursor(), 1);
        // The invalid error carries the reader context after the scan.
        let mut reader = StringReader::new("-x");
        let error = read_number(
            &mut reader,
            |text| text.parse::<i32>().ok(),
            built_in::reader_invalid_int,
        )
        .unwrap_err();
        assert_eq!(error.error_type().translation_key(), "parsing.int.invalid");
        assert_eq!(error.cursor(), Some(1));
        assert_eq!(reader.cursor(), 1);
    }

    #[test]
    fn wire_names() {
        let wire = ArgumentType::<CommandSource>::wire(&IntRangeArgument).unwrap();
        assert_eq!(
            super::super::parser_id(&wire.parser),
            super::super::parser_id("minecraft:int_range")
        );
        let wire = ArgumentType::<CommandSource>::wire(&FloatRangeArgument).unwrap();
        assert_eq!(
            super::super::parser_id(&wire.parser),
            super::super::parser_id("minecraft:float_range")
        );
    }
}
