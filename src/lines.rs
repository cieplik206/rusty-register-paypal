//! What the shopper sees on PayPal: the order's lines, shipping, tax and discount, in minor units
//! of the order's currency, reconciled so that PayPal's total is the order's grand total exactly.
//! A difference the lines leave (rounding of unit prices) goes into handling or the discount.

use rusty_register::models::sales::{Order, OrderItem};

use crate::money;

/// One line of the order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub name: String,
    pub sku: Option<String>,
    pub quantity: i64,
    /// The unit price in minor units.
    pub unit: i64,
    pub physical: bool,
}

/// The order as PayPal is shown it. `item_total + shipping + tax + handling - discount == total`
/// always holds; `lines` is empty when the order's lines cannot be shown faithfully, and PayPal
/// is then given the total alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Breakdown {
    pub lines: Vec<Line>,
    pub item_total: i64,
    pub shipping: i64,
    pub tax: i64,
    pub handling: i64,
    pub discount: i64,
    pub total: i64,
}

impl Breakdown {
    /// The order's breakdown, for a payment of `total` minor units with `exponent` decimals.
    pub async fn of(order: &Order, total: i64, exponent: u32) -> laravel::Result<Self> {
        let items: Vec<OrderItem> = order.items().get().await?;
        let round = |amount: Option<&laravel::numeric::Decimal>| {
            amount.and_then(|amount| money::rounded_minor_units(amount, exponent))
        };

        let lines: Option<Vec<Line>> = items
            .iter()
            .map(|item| {
                let quantity = i64::from(item.qty_ordered.unwrap_or(0));
                let unit = money::rounded_minor_units(&item.price, exponent)?;

                (quantity >= 1).then(|| Line {
                    name: truncate(item.name.as_deref().unwrap_or_default(), 127),
                    sku: item.sku.as_deref().map(|sku| truncate(sku, 127)),
                    quantity,
                    unit,
                    physical: item.is_stockable(),
                })
            })
            .collect();

        let shipping = round(order.shipping_amount.as_ref()).unwrap_or(0);
        let tax = round(order.tax_amount.as_ref()).unwrap_or(0);
        let discount = order
            .discount_amount
            .as_ref()
            .map(|discount| discount.abs())
            .and_then(|discount| money::rounded_minor_units(&discount, exponent))
            .unwrap_or(0);

        Ok(Self::reconcile(
            lines.unwrap_or_default(),
            shipping,
            tax,
            discount,
            total,
        ))
    }

    /// The lines with the amounts around them, the difference to `total` in handling or discount.
    pub fn reconcile(lines: Vec<Line>, shipping: i64, tax: i64, discount: i64, total: i64) -> Self {
        let item_total: Option<i64> = lines.iter().try_fold(0_i64, |sum, line| {
            sum.checked_add(line.unit.checked_mul(line.quantity)?)
        });

        let Some(item_total) = item_total.filter(|_| !lines.is_empty()) else {
            return Self::total_only(total);
        };

        let shown = item_total + shipping + tax - discount;
        let (handling, discount) = if shown <= total {
            (total - shown, discount)
        } else {
            (0, discount + (shown - total))
        };

        // PayPal refuses a discount larger than what it discounts.
        if discount > item_total + shipping + tax + handling {
            return Self::total_only(total);
        }

        Self {
            lines,
            item_total,
            shipping,
            tax,
            handling,
            discount,
            total,
        }
    }

    fn total_only(total: i64) -> Self {
        Self {
            lines: Vec::new(),
            item_total: total,
            shipping: 0,
            tax: 0,
            handling: 0,
            discount: 0,
            total,
        }
    }
}

fn truncate(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(unit: i64, quantity: i64) -> Line {
        Line {
            name: "Thing".into(),
            sku: None,
            quantity,
            unit,
            physical: true,
        }
    }

    fn check(breakdown: &Breakdown) {
        assert_eq!(
            breakdown.item_total + breakdown.shipping + breakdown.tax + breakdown.handling - breakdown.discount,
            breakdown.total
        );
        assert!(breakdown.handling >= 0 && breakdown.discount >= 0);
    }

    #[test]
    fn keeps_amounts_that_already_add_up() {
        let breakdown = Breakdown::reconcile(vec![line(1000, 2)], 500, 230, 100, 2630);
        check(&breakdown);
        assert_eq!((breakdown.handling, breakdown.discount), (0, 100));
        assert_eq!(breakdown.lines.len(), 1);
    }

    #[test]
    fn puts_a_rounding_difference_into_handling_or_the_discount() {
        let up = Breakdown::reconcile(vec![line(333, 3)], 0, 0, 0, 1000);
        check(&up);
        assert_eq!(up.handling, 1);

        let down = Breakdown::reconcile(vec![line(334, 3)], 0, 0, 0, 1000);
        check(&down);
        assert_eq!(down.discount, 2);
    }

    #[test]
    fn falls_back_to_the_total_alone() {
        let none = Breakdown::reconcile(Vec::new(), 100, 0, 0, 1100);
        check(&none);
        assert!(none.lines.is_empty());

        let overflow = Breakdown::reconcile(vec![line(i64::MAX, 2)], 0, 0, 0, 100);
        check(&overflow);
        assert!(overflow.lines.is_empty());
    }
}
