//! WolframAlpha-style computable knowledge, reimplemented from behavior
//! (FOSS recon: docs/recon/2026-10-08-foss-cas-recon.md) as a pure
//! std-only module — no new dependencies, no IO, no network.
//!
//! Query classes in scope (recon, "WolframAlpha behavior to remake"):
//!
//! 1. Arithmetic — [`eval_expr`]: recursive-descent over `+ - * / ^`,
//!    parentheses, unary minus, floats. `^` is power (Wolfram
//!    semantics, not XOR) and right-associative, so `-2^2` is
//!    `-(2^2) = -4` and `2^3^2` is `2^(3^2) = 512`. Division by zero
//!    is an error, never `inf`.
//! 2. Unit conversion — [`convert`]: length (m km cm mm mi yd ft in),
//!    mass (kg g lb oz), time (s min h day week), data (b kb mb gb,
//!    base 1024), temperature (C F K, affine with offset). Unknown
//!    units and cross-dimension pairs are errors.
//! 3. Date math — [`date_diff`] / [`add_days`]: days between
//!    `YYYY-MM-DD` dates and date ± N days, via Hinnant's
//!    `days_from_civil` (public domain).

// ——————————————————————————————————————
// 1. Arithmetic
// ——————————————————————————————————————

/// Evaluate an arithmetic expression: `+ - * / ^`, parentheses, unary
/// minus, floats (and `1e3`-style exponents).
///
/// Precedence (low → high): `+ -`, `* /`, unary `-`, `^` (right-assoc).
/// Returns `Err` on any syntax error and on division by zero — never
/// `inf`/`NaN` from `x/0`.
pub fn eval_expr(src: &str) -> Result<f64, String> {
    let mut p = Parser::new(src);
    p.skip_ws();
    let v = p.parse_expr()?;
    p.skip_ws();
    if p.pos != p.src.len() {
        return Err(format!("unexpected trailing input at position {}", p.pos));
    }
    Ok(v)
}

struct Parser<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src: src.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    // expr := term (('+' | '-') term)*
    fn parse_expr(&mut self) -> Result<f64, String> {
        let mut acc = self.parse_term()?;
        loop {
            self.skip_ws();
            match self.peek() {
                Some(b'+') => {
                    self.pos += 1;
                    self.skip_ws();
                    acc += self.parse_term()?;
                }
                Some(b'-') => {
                    self.pos += 1;
                    self.skip_ws();
                    acc -= self.parse_term()?;
                }
                _ => return Ok(acc),
            }
        }
    }

    // term := factor (('*' | '/') factor)*
    fn parse_term(&mut self) -> Result<f64, String> {
        let mut acc = self.parse_factor()?;
        loop {
            self.skip_ws();
            match self.peek() {
                Some(b'*') => {
                    self.pos += 1;
                    self.skip_ws();
                    acc *= self.parse_factor()?;
                }
                Some(b'/') => {
                    self.pos += 1;
                    self.skip_ws();
                    let rhs = self.parse_factor()?;
                    if rhs == 0.0 {
                        return Err("division by zero".into());
                    }
                    acc /= rhs;
                }
                _ => return Ok(acc),
            }
        }
    }

    // factor := '-' factor | '+' factor | power
    // (unary minus binds looser than `^`, so -2^2 = -(2^2), Wolfram/Python style)
    fn parse_factor(&mut self) -> Result<f64, String> {
        match self.peek() {
            Some(b'-') => {
                self.pos += 1;
                self.skip_ws();
                Ok(-self.parse_factor()?)
            }
            Some(b'+') => {
                self.pos += 1;
                self.skip_ws();
                self.parse_factor()
            }
            _ => self.parse_power(),
        }
    }

    // power := primary ('^' factor)?  — right-associative
    fn parse_power(&mut self) -> Result<f64, String> {
        let base = self.parse_primary()?;
        self.skip_ws();
        if self.peek() == Some(b'^') {
            self.pos += 1;
            self.skip_ws();
            let exp = self.parse_factor()?;
            Ok(base.powf(exp))
        } else {
            Ok(base)
        }
    }

    // primary := NUMBER | '(' expr ')'
    fn parse_primary(&mut self) -> Result<f64, String> {
        match self.peek() {
            Some(b'(') => {
                self.pos += 1;
                self.skip_ws();
                let v = self.parse_expr()?;
                self.skip_ws();
                if self.peek() != Some(b')') {
                    return Err("expected ')'".into());
                }
                self.pos += 1;
                Ok(v)
            }
            Some(c) if c.is_ascii_digit() || c == b'.' => self.parse_number(),
            Some(c) => Err(format!(
                "unexpected character '{}' at position {}",
                c as char, self.pos
            )),
            None => Err("unexpected end of input".into()),
        }
    }

    fn parse_number(&mut self) -> Result<f64, String> {
        let start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9') | Some(b'.')) {
            self.pos += 1;
        }
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("expected digits in exponent".into());
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let lit = std::str::from_utf8(&self.src[start..self.pos])
            .map_err(|_| "invalid number literal".to_string())?;
        lit.parse::<f64>()
            .map_err(|_| format!("invalid number literal '{lit}'"))
    }
}

// ——————————————————————————————————————
// 2. Unit conversion
// ——————————————————————————————————————

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dim {
    Length,
    Mass,
    Time,
    Data,
}

/// Factor to the dimension's base unit (m, kg, s, b).
fn unit_table(unit: &str) -> Option<(Dim, f64)> {
    let f = |d, v| Some((d, v));
    match unit {
        // length → m
        "m" => f(Dim::Length, 1.0),
        "km" => f(Dim::Length, 1000.0),
        "cm" => f(Dim::Length, 0.01),
        "mm" => f(Dim::Length, 0.001),
        "mi" => f(Dim::Length, 1609.344),
        "yd" => f(Dim::Length, 0.9144),
        "ft" => f(Dim::Length, 0.3048),
        "in" => f(Dim::Length, 0.0254),
        // mass → kg
        "kg" => f(Dim::Mass, 1.0),
        "g" => f(Dim::Mass, 0.001),
        "lb" => f(Dim::Mass, 0.453_592_37),
        "oz" => f(Dim::Mass, 0.028_349_523_125),
        // time → s
        "s" => f(Dim::Time, 1.0),
        "min" => f(Dim::Time, 60.0),
        "h" => f(Dim::Time, 3600.0),
        "day" => f(Dim::Time, 86_400.0),
        "week" => f(Dim::Time, 604_800.0),
        // data → b (base 1024)
        "b" => f(Dim::Data, 1.0),
        "kb" => f(Dim::Data, 1024.0),
        "mb" => f(Dim::Data, 1024.0 * 1024.0),
        "gb" => f(Dim::Data, 1024.0 * 1024.0 * 1024.0),
        _ => None,
    }
}

fn is_temp(unit: &str) -> bool {
    matches!(unit, "C" | "F" | "K")
}

/// Convert `value` from unit `from` to unit `to`.
///
/// Temperature (C F K) is affine — scale plus offset — so it never
/// touches the multiplicative factor table. Returns the converted value
/// paired with the target unit string. Unit symbols are case-sensitive
/// and exact; unknown units and cross-dimension pairs are `Err`.
pub fn convert(value: f64, from: &str, to: &str) -> Result<(f64, String), String> {
    if is_temp(from) {
        if !is_temp(to) {
            return Err(format!("cross-dimension conversion '{from}' -> '{to}'"));
        }
        let c = match from {
            "C" => value,
            "F" => (value - 32.0) * 5.0 / 9.0,
            _ => value - 273.15, // K
        };
        let out = match to {
            "C" => c,
            "F" => c * 9.0 / 5.0 + 32.0,
            _ => c + 273.15, // K
        };
        return Ok((out, to.to_string()));
    }
    let (from_dim, from_factor) =
        unit_table(from).ok_or_else(|| format!("unknown unit '{from}'"))?;
    if is_temp(to) {
        return Err(format!("cross-dimension conversion '{from}' -> '{to}'"));
    }
    let (to_dim, to_factor) = unit_table(to).ok_or_else(|| format!("unknown unit '{to}'"))?;
    if from_dim != to_dim {
        return Err(format!("cross-dimension conversion '{from}' -> '{to}'"));
    }
    Ok((value * from_factor / to_factor, to.to_string()))
}

// ——————————————————————————————————————
// 3. Date math
// ——————————————————————————————————————

/// Days since 1970-01-01 for a proleptic Gregorian date (year, month
/// 1-12, day 1-31).
///
/// Algorithm: Howard Hinnant's `days_from_civil` from
/// <https://howardhinnant.github.io/date_algorithms.html>, which the
/// author dedicated to the public domain (see docs/recon/2026-10-08-
/// foss-cas-recon.md, license audit). Reimplemented here from that
/// text with attribution, per the repo's copy-only-MIT/PD rule.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    // floor division via the truncating-division adjustment
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let doy = (153 * if m > 2 { m - 3 } else { m + 9 } + 2) / 5 + d - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146097 + doe - 719468
}

/// Inverse of [`days_from_civil`] (same public-domain source): the
/// (year, month, day) for a day count since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(y) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Parse a strict `YYYY-MM-DD` date; validates real calendar dates
/// (month 1-12, day in month, leap years).
fn parse_date(s: &str) -> Result<(i64, i64, i64), String> {
    let bad = || format!("invalid date '{s}': expected YYYY-MM-DD");
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 3
        || parts[0].len() != 4
        || parts[1].len() != 2
        || parts[2].len() != 2
        || !parts.iter().all(|p| p.chars().all(|c| c.is_ascii_digit()))
    {
        return Err(bad());
    }
    let y: i64 = parts[0].parse().map_err(|_| bad())?;
    let m: i64 = parts[1].parse().map_err(|_| bad())?;
    let d: i64 = parts[2].parse().map_err(|_| bad())?;
    if !(1..=12).contains(&m) {
        return Err(format!("invalid date '{s}': month {m} out of range"));
    }
    if !(1..=days_in_month(y, m)).contains(&d) {
        return Err(format!("invalid date '{s}': day {d} out of range"));
    }
    Ok((y, m, d))
}

fn format_date((y, m, d): (i64, i64, i64)) -> String {
    format!("{y:04}-{m:02}-{d:02}")
}

/// Whole days between two `YYYY-MM-DD` dates: `days(b) - days(a)`,
/// so the later date minus the earlier one is positive.
pub fn date_diff(a: &str, b: &str) -> Result<i64, String> {
    let (ya, ma, da) = parse_date(a)?;
    let (yb, mb, db) = parse_date(b)?;
    Ok(days_from_civil(yb, mb, db) - days_from_civil(ya, ma, da))
}

/// The `YYYY-MM-DD` date that is `days` days after (or before, when
/// negative) `date`.
pub fn add_days(date: &str, days: i64) -> Result<String, String> {
    let (y, m, d) = parse_date(date)?;
    Ok(format_date(civil_from_days(
        days_from_civil(y, m, d) + days,
    )))
}

// ——————————————————————————————————————
// Tests
// ——————————————————————————————————————

#[cfg(test)]
mod tests {
    use super::*;

    // ——— eval_expr ———

    #[test]
    fn eval_precedence_and_parens() {
        assert_eq!(eval_expr("2+3*4").unwrap(), 14.0);
        assert_eq!(eval_expr("(2+3)*4").unwrap(), 20.0);
        assert!((eval_expr("10/4").unwrap() - 2.5).abs() < 1e-12);
        assert!((eval_expr("3.5*2").unwrap() - 7.0).abs() < 1e-12);
        assert_eq!(eval_expr("2*3^2").unwrap(), 18.0);
        assert_eq!(eval_expr("2^3*4").unwrap(), 32.0);
        assert_eq!(eval_expr("1.5e2").unwrap(), 150.0);
        assert_eq!(eval_expr("  1 + 2 * 3  ").unwrap(), 7.0);
    }

    #[test]
    fn eval_unary_minus_and_power() {
        assert_eq!(eval_expr("-3+2").unwrap(), -1.0);
        // Wolfram convention: -2^2 = -(2^2)
        assert_eq!(eval_expr("-2^2").unwrap(), -4.0);
        // ^ is right-associative: 2^3^2 = 2^(3^2)
        assert_eq!(eval_expr("2^3^2").unwrap(), 512.0);
        assert!((eval_expr("2^-3").unwrap() - 0.125).abs() < 1e-12);
        assert_eq!(eval_expr("(-2)^2").unwrap(), 4.0);
        assert_eq!(eval_expr("2--3").unwrap(), 5.0);
        assert_eq!(eval_expr("2*-3").unwrap(), -6.0);
    }

    #[test]
    fn eval_division_by_zero_is_err_never_inf() {
        assert!(eval_expr("1/0").is_err());
        assert!(eval_expr("1/(2-2)").is_err());
        assert!(eval_expr("0/0").is_err());
    }

    #[test]
    fn eval_syntax_errors() {
        assert!(eval_expr("").is_err());
        assert!(eval_expr("1 +").is_err());
        assert!(eval_expr("(1+2").is_err());
        assert!(eval_expr("1 2").is_err());
        assert!(eval_expr("1 & 2").is_err());
        assert!(eval_expr("abc").is_err());
        assert!(eval_expr("()").is_err());
        assert!(eval_expr("1e").is_err());
    }

    // ——— convert ———

    #[test]
    fn convert_length() {
        assert_eq!(convert(1.0, "km", "m").unwrap(), (1000.0, "m".into()));
        assert!((convert(5.0, "km", "mi").unwrap().0 - 3.106856).abs() < 1e-4);
        assert!((convert(1.0, "ft", "in").unwrap().0 - 12.0).abs() < 1e-12);
        assert!((convert(1.0, "mi", "yd").unwrap().0 - 1760.0).abs() < 1e-9);
        assert!((convert(2.54, "cm", "in").unwrap().0 - 1.0).abs() < 1e-12);
    }

    #[test]
    fn convert_mass_time_data() {
        assert_eq!(convert(1.0, "kg", "g").unwrap(), (1000.0, "g".into()));
        assert!((convert(1.0, "lb", "oz").unwrap().0 - 16.0).abs() < 1e-9);
        assert_eq!(convert(2.0, "h", "min").unwrap(), (120.0, "min".into()));
        assert_eq!(convert(1.0, "week", "day").unwrap(), (7.0, "day".into()));
        assert_eq!(convert(1.0, "mb", "kb").unwrap(), (1024.0, "kb".into()));
        assert_eq!(
            convert(1.0, "gb", "b").unwrap(),
            (1024.0 * 1024.0 * 1024.0, "b".into())
        );
    }

    #[test]
    fn convert_temperature_offsets() {
        assert_eq!(convert(100.0, "C", "F").unwrap(), (212.0, "F".into()));
        assert_eq!(convert(0.0, "C", "K").unwrap(), (273.15, "K".into()));
        assert!(convert(32.0, "F", "C").unwrap().0.abs() < 1e-12);
        assert!((convert(212.0, "F", "K").unwrap().0 - 373.15).abs() < 1e-9);
        assert!((convert(300.0, "K", "C").unwrap().0 - 26.85).abs() < 1e-9);
    }

    #[test]
    fn convert_same_unit_is_identity() {
        assert_eq!(convert(5.0, "m", "m").unwrap(), (5.0, "m".into()));
        assert_eq!(convert(98.6, "F", "F").unwrap(), (98.6, "F".into()));
    }

    #[test]
    fn convert_unknown_unit_is_err() {
        assert!(convert(1.0, "furlong", "m").is_err());
        assert!(convert(1.0, "m", "furlong").is_err());
        assert!(convert(1.0, "M", "m").is_err()); // case-sensitive
        assert!(convert(1.0, "m", "min ").is_err());
    }

    #[test]
    fn convert_cross_dimension_is_err() {
        assert!(convert(1.0, "m", "kg").is_err());
        assert!(convert(1.0, "kg", "s").is_err());
        assert!(convert(1.0, "mb", "min").is_err());
        assert!(convert(1.0, "C", "m").is_err());
        assert!(convert(1.0, "m", "F").is_err());
        assert!(convert(1.0, "C", "b").is_err());
    }

    // ——— date_diff / add_days ———

    #[test]
    fn date_diff_days_between() {
        assert_eq!(date_diff("2024-01-01", "2026-10-08").unwrap(), 1011);
        assert_eq!(date_diff("2026-10-08", "2024-01-01").unwrap(), -1011);
        assert_eq!(date_diff("1970-01-01", "1970-01-01").unwrap(), 0);
    }

    #[test]
    fn date_diff_leap_years() {
        // 2024 is a leap year: Feb 28 -> Mar 1 spans the 29th
        assert_eq!(date_diff("2024-02-28", "2024-03-01").unwrap(), 2);
        // 2023 is not: the same span is 1 day
        assert_eq!(date_diff("2023-02-28", "2023-03-01").unwrap(), 1);
        // Hinnant's reference value: days_from_civil(2000, 3, 1) = 11017
        assert_eq!(date_diff("1970-01-01", "2000-03-01").unwrap(), 11017);
    }

    #[test]
    fn add_days_wraps_months_and_leap() {
        assert_eq!(add_days("2024-02-28", 1).unwrap(), "2024-02-29");
        assert_eq!(add_days("2024-02-28", 2).unwrap(), "2024-03-01");
        assert_eq!(add_days("2023-02-28", 1).unwrap(), "2023-03-01");
        assert_eq!(add_days("2026-10-08", -8).unwrap(), "2026-09-30");
        assert_eq!(add_days("2026-12-31", 1).unwrap(), "2027-01-01");
        assert_eq!(add_days("2024-01-01", 0).unwrap(), "2024-01-01");
    }

    #[test]
    fn date_errors_bad_format_and_invalid_dates() {
        assert!(date_diff("2024-1-1", "2024-01-02").is_err());
        assert!(date_diff("not-a-date", "2024-01-02").is_err());
        assert!(date_diff("2024-02-30", "2024-01-02").is_err());
        assert!(date_diff("2024-13-01", "2024-01-02").is_err());
        assert!(date_diff("2024-00-10", "2024-01-02").is_err());
        assert!(add_days("2024-02-30", 1).is_err());
        assert!(add_days("2024/01/02", 1).is_err());
        assert!(add_days("2024-01-02", 1).is_ok());
    }
}
