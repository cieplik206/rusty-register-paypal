//! Amounts as PayPal takes them: whole minor units of a currency PayPal supports, written with the
//! currency's own number of decimals. Nothing is converted: a payment is always in the order's
//! own currency.

use laravel::numeric::Decimal;

/// The currencies PayPal takes payments in, with the decimals PayPal accepts for each
/// (`HUF`, `JPY` and `TWD` take whole units only).
const CURRENCIES: &[(&str, u32)] = &[
    ("AUD", 2),
    ("BRL", 2),
    ("CAD", 2),
    ("CNY", 2),
    ("CZK", 2),
    ("DKK", 2),
    ("EUR", 2),
    ("HKD", 2),
    ("HUF", 0),
    ("ILS", 2),
    ("JPY", 0),
    ("MYR", 2),
    ("MXN", 2),
    ("TWD", 0),
    ("NZD", 2),
    ("NOK", 2),
    ("PHP", 2),
    ("PLN", 2),
    ("GBP", 2),
    ("SGD", 2),
    ("SEK", 2),
    ("CHF", 2),
    ("THB", 2),
    ("USD", 2),
];

/// The decimals PayPal takes in the currency, `None` for a currency PayPal does not support.
pub fn exponent(currency: &str) -> Option<u32> {
    CURRENCIES
        .iter()
        .find(|(code, _)| *code == currency)
        .map(|(_, exponent)| *exponent)
}

/// The amount in minor units, when it has no more decimals than the currency takes (the core keeps
/// four; the rest must be zeros). A negative amount has none.
pub fn exact_minor_units(amount: &Decimal, exponent: u32) -> Option<i64> {
    let (units, rest) = split(amount, exponent)?;

    (rest == 0).then_some(units)
}

/// The amount in minor units, rounded half up. A negative amount has none.
pub fn rounded_minor_units(amount: &Decimal, exponent: u32) -> Option<i64> {
    let (units, rest) = split(amount, exponent)?;
    let places = 4 - exponent.min(4);
    let half = 5 * 10_i64.pow(places.saturating_sub(1));

    if places == 0 {
        return Some(units);
    }

    units.checked_add(i64::from(rest >= half))
}

/// Whole minor units, and what is left of the four decimals below them. The amount is first
/// rounded to the four decimals the core stores: a cart's totals computed in memory can carry
/// floating point noise (`133.44999…`) that the stored order no longer has.
fn split(amount: &Decimal, exponent: u32) -> Option<(i64, i64)> {
    let text = amount.round(4).with_scale(4).to_string();

    if text.starts_with('-') {
        return None;
    }

    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let fraction = format!("{fraction:0<4}");
    let whole: i64 = whole.parse().ok()?;
    let exponent = exponent.min(4) as usize;
    let kept: i64 = if exponent == 0 {
        0
    } else {
        fraction[..exponent].parse().ok()?
    };
    let rest: i64 = if exponent == 4 {
        0
    } else {
        fraction[exponent..].parse().ok()?
    };

    let units = whole.checked_mul(10_i64.pow(exponent as u32))?.checked_add(kept)?;

    Some((units, rest))
}

/// An amount PayPal wrote (`"123.45"`, `"123"`), in minor units. Anything with more decimals than
/// the currency takes, a sign, an exponent or other characters is refused.
pub fn parse(value: &str, exponent: u32) -> Option<i64> {
    let value = value.trim();
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));

    if whole.is_empty()
        || !whole.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
        || (value.contains('.') && fraction.is_empty())
    {
        return None;
    }

    let exponent = exponent as usize;
    let (kept, extra) = if fraction.len() > exponent {
        fraction.split_at(exponent)
    } else {
        (fraction, "")
    };

    if extra.bytes().any(|byte| byte != b'0') {
        return None;
    }

    let kept = format!("{kept:0<exponent$}");
    let whole: i64 = whole.parse().ok()?;
    let kept: i64 = if exponent == 0 { 0 } else { kept.parse().ok()? };

    whole.checked_mul(10_i64.pow(exponent as u32))?.checked_add(kept)
}

/// Minor units written the way PayPal takes them: `12345` and 2 decimals is `"123.45"`.
pub fn format(minor: i64, exponent: u32) -> String {
    if exponent == 0 {
        return minor.to_string();
    }

    let scale = 10_i64.pow(exponent);
    let sign = if minor < 0 { "-" } else { "" };
    let minor = minor.abs();

    format!(
        "{sign}{}.{:0width$}",
        minor / scale,
        minor % scale,
        width = exponent as usize
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decimal(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    #[test]
    fn knows_the_currencies_paypal_supports() {
        assert_eq!(exponent("PLN"), Some(2));
        assert_eq!(exponent("JPY"), Some(0));
        assert_eq!(exponent("INR"), None);
    }

    #[test]
    fn counts_minor_units_exactly() {
        assert_eq!(exact_minor_units(&decimal("123.4500"), 2), Some(12345));
        assert_eq!(exact_minor_units(&decimal("123.4550"), 2), None);
        assert_eq!(exact_minor_units(&decimal("1200.0000"), 0), Some(1200));
        assert_eq!(exact_minor_units(&decimal("1200.5000"), 0), None);
        assert_eq!(exact_minor_units(&decimal("-1"), 2), None);
        assert_eq!(
            exact_minor_units(&decimal("133.44999999999999573674358543939888477325439453"), 2),
            Some(13345),
            "a cart total with floating point noise"
        );
    }

    #[test]
    fn rounds_half_up() {
        assert_eq!(rounded_minor_units(&decimal("19.9949"), 2), Some(1999));
        assert_eq!(rounded_minor_units(&decimal("19.9950"), 2), Some(2000));
        assert_eq!(rounded_minor_units(&decimal("10.5"), 0), Some(11));
        assert_eq!(rounded_minor_units(&decimal("10.4999"), 0), Some(10));
    }

    #[test]
    fn reads_paypal_amounts_strictly() {
        assert_eq!(parse("123.45", 2), Some(12345));
        assert_eq!(parse("123.4", 2), Some(12340));
        assert_eq!(parse("123", 2), Some(12300));
        assert_eq!(parse("123.450", 2), Some(12345));
        assert_eq!(parse("123.451", 2), None);
        assert_eq!(parse("1200", 0), Some(1200));
        assert_eq!(parse("1200.00", 0), Some(1200));
        assert_eq!(parse("1200.50", 0), None);
        assert_eq!(parse("-1.00", 2), None);
        assert_eq!(parse("1e3", 2), None);
        assert_eq!(parse("", 2), None);
        assert_eq!(parse("1.", 2), None);
        assert_eq!(parse(".5", 2), None);
    }

    #[test]
    fn writes_amounts_with_the_currencys_decimals() {
        assert_eq!(format(12345, 2), "123.45");
        assert_eq!(format(5, 2), "0.05");
        assert_eq!(format(1200, 0), "1200");
    }
}
