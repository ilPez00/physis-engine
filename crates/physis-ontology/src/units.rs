//! A minimal physical-unit table: the QUDT seam.
//!
//! Units travel in observation bodies as `unit:<symbol>` tokens
//! (e.g. `temperature:208.4 unit:degC`, `position:120.5 unit:mm`).
//! This table gives those symbols a shared, checkable meaning so a
//! constraint check can reject a dimension error (`position:500
//! unit:degC`) without pulling a units crate into the deterministic
//! core. The full QUDT vocabulary is deliberately NOT here — this is
//! the seam where a units library (uom / QUDT) can be adopted later
//! without changing the body grammar.

use std::collections::BTreeMap;

/// A measurable kind of quantity. Two units agree dimensionally
/// when their dimensions are equal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dimension {
    Temperature,
    Length,
    Speed,
    Time,
    Fraction,
    Frequency,
    Current,
    Voltage,
    Power,
    Force,
    Mass,
    Pressure,
    Energy,
    Acceleration,
    Currency,
}

impl Dimension {
    pub fn name(&self) -> &'static str {
        match self {
            Dimension::Temperature => "temperature",
            Dimension::Length => "length",
            Dimension::Speed => "speed",
            Dimension::Time => "time",
            Dimension::Fraction => "fraction",
            Dimension::Frequency => "frequency",
            Dimension::Current => "current",
            Dimension::Voltage => "voltage",
            Dimension::Power => "power",
            Dimension::Force => "force",
            Dimension::Mass => "mass",
            Dimension::Pressure => "pressure",
            Dimension::Energy => "energy",
            Dimension::Acceleration => "acceleration",
            Dimension::Currency => "currency",
        }
    }
}

/// One unit symbol, its human name and its dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unit {
    pub symbol: &'static str,
    pub name: &'static str,
    pub dimension: Dimension,
}

/// The bounded table. Symbols are the tokens the body grammar
/// accepts after `unit:`. Extending the table extends what the
/// constraint checker can validate — nothing else changes.
pub const UNITS: &[Unit] = &[
    Unit {
        symbol: "degC",
        name: "degree Celsius",
        dimension: Dimension::Temperature,
    },
    Unit {
        symbol: "K",
        name: "kelvin",
        dimension: Dimension::Temperature,
    },
    Unit {
        symbol: "mm",
        name: "millimetre",
        dimension: Dimension::Length,
    },
    Unit {
        symbol: "m",
        name: "metre",
        dimension: Dimension::Length,
    },
    Unit {
        symbol: "um",
        name: "micrometre",
        dimension: Dimension::Length,
    },
    Unit {
        symbol: "mm_s",
        name: "millimetre per second",
        dimension: Dimension::Speed,
    },
    Unit {
        symbol: "mm_s2",
        name: "millimetre per second squared",
        dimension: Dimension::Acceleration,
    },
    Unit {
        symbol: "s",
        name: "second",
        dimension: Dimension::Time,
    },
    Unit {
        symbol: "ms",
        name: "millisecond",
        dimension: Dimension::Time,
    },
    Unit {
        symbol: "pct",
        name: "percent",
        dimension: Dimension::Fraction,
    },
    Unit {
        symbol: "ratio",
        name: "ratio",
        dimension: Dimension::Fraction,
    },
    Unit {
        symbol: "Hz",
        name: "hertz",
        dimension: Dimension::Frequency,
    },
    Unit {
        symbol: "A",
        name: "ampere",
        dimension: Dimension::Current,
    },
    Unit {
        symbol: "V",
        name: "volt",
        dimension: Dimension::Voltage,
    },
    Unit {
        symbol: "W",
        name: "watt",
        dimension: Dimension::Power,
    },
    Unit {
        symbol: "N",
        name: "newton",
        dimension: Dimension::Force,
    },
    Unit {
        symbol: "g",
        name: "gram",
        dimension: Dimension::Mass,
    },
    Unit {
        symbol: "Pa",
        name: "pascal",
        dimension: Dimension::Pressure,
    },
    Unit {
        symbol: "J",
        name: "joule",
        dimension: Dimension::Energy,
    },
    Unit {
        symbol: "kWh",
        name: "kilowatt-hour",
        dimension: Dimension::Energy,
    },
    Unit {
        symbol: "EUR",
        name: "euro",
        dimension: Dimension::Currency,
    },
    Unit {
        symbol: "USD",
        name: "us dollar",
        dimension: Dimension::Currency,
    },
    Unit {
        symbol: "GBP",
        name: "british pound",
        dimension: Dimension::Currency,
    },
];

fn table() -> BTreeMap<&'static str, Unit> {
    UNITS.iter().map(|u| (u.symbol, *u)).collect()
}

/// Look up one unit symbol. `None` means the symbol is not in the
/// table — an unknown unit is a mapping gap to fix in `UNITS`,
/// never a silent pass.
pub fn unit(symbol: &str) -> Option<Unit> {
    table().get(symbol).copied()
}

/// The dimension of a unit symbol, when the symbol is known.
pub fn dimension_of(symbol: &str) -> Option<Dimension> {
    unit(symbol).map(|u| u.dimension)
}

/// Does `symbol` measure the dimension `expected`? Unknown symbols
/// fail closed: a claim in an unregistered unit cannot be validated,
/// so it does not pass a dimensional check.
pub fn check_dimension(symbol: &str, expected: Dimension) -> bool {
    dimension_of(symbol) == Some(expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_symbols_resolve_to_dimensions() {
        assert_eq!(dimension_of("degC"), Some(Dimension::Temperature));
        assert_eq!(dimension_of("mm"), Some(Dimension::Length));
        assert_eq!(dimension_of("mm_s"), Some(Dimension::Speed));
    }

    #[test]
    fn dimensional_checks_accept_and_reject() {
        assert!(check_dimension("degC", Dimension::Temperature));
        assert!(check_dimension("mm", Dimension::Length));
        // A position in degrees Celsius is a dimension error.
        assert!(!check_dimension("degC", Dimension::Length));
    }

    #[test]
    fn unknown_units_fail_closed() {
        assert!(unit("furlongs").is_none());
        assert!(!check_dimension("furlongs", Dimension::Length));
    }

    #[test]
    fn table_has_no_duplicate_symbols() {
        let mut seen = std::collections::BTreeSet::new();
        for u in UNITS {
            assert!(seen.insert(u.symbol), "duplicate unit symbol {}", u.symbol);
        }
    }
}
