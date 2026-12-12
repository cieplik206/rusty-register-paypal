//! The PayPal Smart Button: a PayPal order for the core's order, created when the shopper opens
//! PayPal's buttons, and captured once the shopper approved it. The order is paid only when the
//! capture PayPal reports is completed, in the payment's amount and currency, for this payment and
//! (when configured) to the shop's merchant id.
//!
//! PayPal is called outside any transaction. Retried and concurrent calls end on the same PayPal
//! order and capture: creation and capture carry PayPal's idempotency key (`PayPal-Request-Id`)
//! derived from the payment, the PayPal order is bound to the payment once, and settling locks the
//! payment's row.

use laravel::model::update;
use rusty_register::models::sales::{Order, OrderAddress};
use serde_json::{Map, Value, json};

use crate::client::{ApiError, Rest};
use crate::config::Settings;
use crate::lines::Breakdown;
use crate::method::Method;
use crate::models::PaypalPayment;
use crate::payments::{self, Confirmed, Notice};
use crate::{lang, money};

/// The statuses of a PayPal order that may still be approved and captured.
const OPEN: [&str; 4] = ["CREATED", "SAVED", "APPROVED", "PAYER_ACTION_REQUIRED"];

/// Why the Smart Button cannot serve a payment.
#[derive(Debug)]
pub enum Refusal {
    /// The order is paid already.
    Paid,
    /// The method is off or its REST app is not configured.
    Unavailable,
    /// The PayPal order is not the one bound to the payment.
    WrongOrder,
    /// PayPal's order does not match the payment (amount, currency, reference or payee).
    Mismatch,
    /// The shopper has not approved the PayPal order.
    NotApproved,
    /// PayPal declined the funding source; the shopper may pick another one.
    Declined,
    /// PayPal holds the capture for review; an order is not paid yet.
    Pending,
    /// PayPal could not be asked, or refused.
    Api(ApiError),
}

impl From<ApiError> for Refusal {
    fn from(error: ApiError) -> Self {
        Self::Api(error)
    }
}

/// The settings and client of the payment's channel, when the method is on.
async fn client(payment: &PaypalPayment) -> laravel::Result<Result<(Settings, Rest), Refusal>> {
    let settings = Settings::of(Method::SmartButton, payment.channel_code.as_deref(), None).await?;

    if !settings.enabled {
        return Ok(Err(Refusal::Unavailable));
    }

    Ok(match Rest::new(&settings) {
        Ok(rest) => Ok((settings, rest)),
        Err(_) => Err(Refusal::Unavailable),
    })
}

/// The PayPal order the shopper approves: the one bound to the payment while it can still be
/// paid, else a new one.
pub async fn create_order(payment: &PaypalPayment) -> laravel::Result<Result<String, Refusal>> {
    if payment.is_paid() {
        return Ok(Err(Refusal::Paid));
    }

    let (settings, rest) = match client(payment).await? {
        Ok(client) => client,
        Err(refusal) => return Ok(Err(refusal)),
    };

    let mut payment = payment.clone();

    if let Some(bound) = payment.paypal_order_id.clone() {
        match rest.order(&bound).await {
            Ok(details) if OPEN.contains(&details["status"].as_str().unwrap_or_default()) => {
                return Ok(match matches(&details, &payment) {
                    true => Ok(bound),
                    false => Err(Refusal::Mismatch),
                });
            }
            Ok(details) if details["status"] == "COMPLETED" => {
                return Ok(match settle_captured(&payment, &details).await? {
                    Ok(()) => Err(Refusal::Paid),
                    Err(refusal) => Err(refusal),
                });
            }
            // Voided or expired (gone): a new PayPal order under a new idempotency key.
            Ok(_) | Err(ApiError::Refused { status: 404, .. }) => {
                update!(PaypalPayment::query()
                    .filter(PaypalPayment::id.eq(payment.id))
                    .filter(PaypalPayment::paypal_order_id.eq(bound.as_str())) {
                    paypal_order_id: None::<String>,
                    attempt: payment.attempt + 1,
                })
                .await?;
                payment = PaypalPayment::find_or_fail(payment.id).await?;
                if let Some(rebound) = payment.paypal_order_id.clone() {
                    return Ok(Ok(rebound));
                }
            }
            Err(error) => return Ok(Err(Refusal::Api(error))),
        }
    }

    let order = Order::find_or_fail(payment.order_key()?).await?;
    let body = body(&payment, &order, &settings).await?;
    let request_id = format!("{}-{}", payment.reference, payment.attempt);

    let created = match rest.create_order(&body, &request_id).await {
        Ok(created) => created,
        Err(error) => {
            tracing::warn!(payment = payment.id, %error, "paypal: the PayPal order was not created");
            return Ok(Err(Refusal::Api(error)));
        }
    };

    let Some(paypal_order_id) = created["id"].as_str().filter(|id| !id.is_empty() && id.len() <= 64) else {
        return Ok(Err(Refusal::Api(ApiError::Unreadable(200))));
    };

    if !matches(&created, &payment) {
        tracing::error!(
            payment = payment.id,
            "paypal: PayPal created an order that does not match the payment"
        );
        return Ok(Err(Refusal::Mismatch));
    }

    update!(PaypalPayment::query()
        .filter(PaypalPayment::id.eq(payment.id))
        .filter(PaypalPayment::paypal_order_id.is_null()) {
        paypal_order_id: Some(paypal_order_id.to_owned()),
        paypal_status: created["status"].as_str().map(str::to_owned),
    })
    .await?;

    let bound = PaypalPayment::find_or_fail(payment.id).await?.paypal_order_id;

    tracing::info!(
        payment = payment.id,
        paypal_order = paypal_order_id,
        attempt = payment.attempt,
        "paypal: PayPal order created"
    );

    Ok(Ok(bound.unwrap_or_else(|| paypal_order_id.to_owned())))
}

/// Captures the approved PayPal order and settles the payment with the capture. A capture that a
/// lost answer already made is found and settled rather than made again.
pub async fn capture(payment: &PaypalPayment, paypal_order_id: &str) -> laravel::Result<Result<(), Refusal>> {
    if payment.is_paid() {
        return Ok(Ok(()));
    }

    let (_, rest) = match client(payment).await? {
        Ok(client) => client,
        Err(refusal) => return Ok(Err(refusal)),
    };

    if payment.paypal_order_id.as_deref() != Some(paypal_order_id) {
        return Ok(Err(Refusal::WrongOrder));
    }

    let mut details = match rest.order(paypal_order_id).await {
        Ok(details) => details,
        Err(error) => return Ok(Err(Refusal::Api(error))),
    };

    if !matches(&details, payment) {
        record(payment, None, details["status"].as_str(), "amount_mismatch").await;
        return Ok(Err(Refusal::Mismatch));
    }

    match details["status"].as_str().unwrap_or_default() {
        "COMPLETED" => {}
        "APPROVED" => {
            let request_id = format!("{}-capture-{paypal_order_id}", payment.reference);

            details = match rest.capture(paypal_order_id, &request_id).await {
                Ok(captured) => captured,
                Err(error) if error.issue() == Some("ORDER_ALREADY_CAPTURED") => {
                    match rest.order(paypal_order_id).await {
                        Ok(details) => details,
                        Err(error) => return Ok(Err(Refusal::Api(error))),
                    }
                }
                Err(error) if error.issue() == Some("INSTRUMENT_DECLINED") => {
                    record(payment, None, Some("INSTRUMENT_DECLINED"), "declined").await;
                    return Ok(Err(Refusal::Declined));
                }
                Err(error) => {
                    tracing::warn!(payment = payment.id, %error, "paypal: the capture failed");
                    return Ok(Err(Refusal::Api(error)));
                }
            };
        }
        status => {
            payments::note_status(payment.id, status).await?;
            return Ok(Err(Refusal::NotApproved));
        }
    }

    settle_captured(payment, &details).await
}

/// Settles the payment with the completed capture of a PayPal order.
async fn settle_captured(payment: &PaypalPayment, details: &Value) -> laravel::Result<Result<(), Refusal>> {
    let paypal_order_id = details["id"].as_str().unwrap_or_default();
    let unit = &details["purchase_units"][0];
    let captures = unit["payments"]["captures"].as_array().cloned().unwrap_or_default();
    let capture = captures
        .iter()
        .find(|capture| capture["status"] == "COMPLETED")
        .or_else(|| captures.first());

    let Some(capture) = capture else {
        record(payment, None, details["status"].as_str(), "no_capture").await;
        return Ok(Err(Refusal::NotApproved));
    };

    let capture_id = capture["id"].as_str().unwrap_or_default();
    let status = capture["status"].as_str().unwrap_or_default();

    if capture_id.is_empty() || capture_id.len() > 64 || !amount_is(&capture["amount"], payment) {
        record(payment, Some(capture_id), Some(status), "amount_mismatch").await;
        return Ok(Err(Refusal::Mismatch));
    }

    if let Some(custom) = capture["custom_id"].as_str()
        && custom != payment.reference
    {
        record(payment, Some(capture_id), Some(status), "wrong_reference").await;
        return Ok(Err(Refusal::Mismatch));
    }

    if status != "COMPLETED" {
        let reason = capture["status_details"]["reason"].as_str().unwrap_or("UNKNOWN");
        payments::note_status(payment.id, &format!("{status}: {reason}")).await?;
        record(payment, Some(capture_id), Some(status), "pending").await;
        return Ok(Err(Refusal::Pending));
    }

    let settled = payments::settle(
        payment.id,
        &Confirmed {
            transaction_id: capture_id.to_owned(),
            paypal_status: status.to_owned(),
            r#type: details["intent"].as_str().unwrap_or("CAPTURE").to_owned(),
            payer_id: details["payer"]["payer_id"].as_str().map(str::to_owned),
            data: json!({
                "reference": payment.reference,
                "paypal_order_id": paypal_order_id,
                "capture_id": capture_id,
                "status": status,
                "amount": capture["amount"],
                "payee": unit["payee"],
                "payer": {
                    "payer_id": details["payer"]["payer_id"],
                    "email_address": details["payer"]["email_address"],
                },
            }),
        },
    )
    .await?;

    record(payment, Some(capture_id), Some(status), settled.as_str()).await;

    // Whatever settling found, this capture leaves nothing for the shopper to do.
    Ok(Ok(()))
}

/// PayPal's order is for this payment: one purchase unit, the payment's reference, amount and
/// currency, and the configured payee.
fn matches(details: &Value, payment: &PaypalPayment) -> bool {
    let Some([unit]) = details["purchase_units"].as_array().map(Vec::as_slice) else {
        return false;
    };

    let reference = unit["custom_id"]
        .as_str()
        .or_else(|| unit["reference_id"].as_str())
        .is_some_and(|reference| reference == payment.reference);

    let payee = match &payment.receiver {
        Some(merchant) => unit["payee"]["merchant_id"].as_str() == Some(merchant.as_str()),
        None => true,
    };

    reference && payee && amount_is(&unit["amount"], payment)
}

/// The amount is the payment's, in its currency.
fn amount_is(amount: &Value, payment: &PaypalPayment) -> bool {
    let Some(exponent) = money::exponent(&payment.currency) else {
        return false;
    };

    amount["currency_code"].as_str() == Some(payment.currency.as_str())
        && amount["value"].as_str().and_then(|value| money::parse(value, exponent)) == Some(payment.amount)
}

/// The PayPal order for the core's order: its lines, totals and addresses, in its currency.
pub async fn body(payment: &PaypalPayment, order: &Order, settings: &Settings) -> laravel::Result<Value> {
    let currency = payment.currency.as_str();
    let exponent =
        money::exponent(currency).ok_or_else(|| laravel::Error::msg("PayPal does not support the currency."))?;
    let breakdown = Breakdown::of(order, payment.amount, exponent).await?;
    let money = |minor: i64| json!({ "currency_code": currency, "value": money::format(minor, exponent) });

    let mut amount = json!({ "currency_code": currency, "value": money::format(payment.amount, exponent) });
    let mut unit = Map::new();
    unit.insert("reference_id".into(), json!(payment.reference));
    unit.insert("custom_id".into(), json!(payment.reference));
    unit.insert("invoice_id".into(), json!(payment.reference));
    unit.insert(
        "description".into(),
        json!(truncate(
            &lang::get_with("item.order", &[("order", &order.increment_id)]),
            127
        )),
    );

    if !breakdown.lines.is_empty() {
        let mut parts = Map::new();
        parts.insert("item_total".into(), money(breakdown.item_total));
        for (name, value) in [
            ("shipping", breakdown.shipping),
            ("tax_total", breakdown.tax),
            ("handling", breakdown.handling),
            ("discount", breakdown.discount),
        ] {
            if value > 0 {
                parts.insert(name.into(), money(value));
            }
        }
        amount["breakdown"] = Value::Object(parts);

        unit.insert(
            "items".into(),
            Value::Array(
                breakdown
                    .lines
                    .iter()
                    .map(|line| {
                        let mut item = json!({
                            "name": line.name,
                            "quantity": line.quantity.to_string(),
                            "unit_amount": money(line.unit),
                            "category": if line.physical { "PHYSICAL_GOODS" } else { "DIGITAL_GOODS" },
                        });
                        if let Some(sku) = &line.sku {
                            item["sku"] = json!(sku);
                        }
                        item
                    })
                    .collect(),
            ),
        );
    }

    unit.insert("amount".into(), amount);

    if let Some(merchant) = &settings.merchant_id {
        unit.insert("payee".into(), json!({ "merchant_id": merchant }));
    }

    let shipping = order.shipping_address().first().await?;
    let shipping_preference = match shipping.as_ref().and_then(address) {
        Some(address) if has_physical_lines(&breakdown) => {
            let shipping = shipping.as_ref().expect("the address came from it");
            unit.insert(
                "shipping".into(),
                json!({
                    "name": { "full_name": truncate(&format!("{} {}", shipping.first_name, shipping.last_name), 300) },
                    "address": address,
                }),
            );
            "SET_PROVIDED_ADDRESS"
        }
        _ => "NO_SHIPPING",
    };

    let mut body = json!({
        "intent": "CAPTURE",
        "purchase_units": [Value::Object(unit)],
        "application_context": {
            "shipping_preference": shipping_preference,
            "user_action": "PAY_NOW",
        },
    });

    if let Some(billing) = order.billing_address().first().await? {
        let mut payer = json!({
            "name": { "given_name": truncate(&billing.first_name, 140), "surname": truncate(&billing.last_name, 140) },
        });
        if let Some(email) = billing.email.as_deref().or(order.customer_email.as_deref()) {
            payer["email_address"] = json!(email);
        }
        if let Some(address) = address(&billing) {
            payer["address"] = address;
        }
        body["payer"] = payer;
    }

    Ok(body)
}

fn has_physical_lines(breakdown: &Breakdown) -> bool {
    breakdown.lines.is_empty() || breakdown.lines.iter().any(|line| line.physical)
}

/// An address as PayPal takes it, when it has the parts PayPal requires.
fn address(address: &OrderAddress) -> Option<Value> {
    let country = address
        .country
        .as_deref()
        .map(str::trim)
        .filter(|country| country.len() == 2)?;
    let mut lines = address.address.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.next()?;
    let rest = lines.collect::<Vec<_>>().join(" ");

    let mut value = json!({
        "address_line_1": truncate(first, 300),
        "admin_area_2": truncate(&address.city, 120),
        "country_code": country.to_ascii_uppercase(),
    });
    if !rest.is_empty() {
        value["address_line_2"] = json!(truncate(&rest, 300));
    }
    if let Some(state) = address.state.as_deref().filter(|state| !state.is_empty()) {
        value["admin_area_1"] = json!(truncate(state, 300));
    }
    if let Some(postcode) = address.postcode.as_deref().filter(|postcode| !postcode.is_empty()) {
        value["postal_code"] = json!(truncate(postcode, 60));
    }

    Some(value)
}

fn truncate(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

async fn record(payment: &PaypalPayment, transaction: Option<&str>, status: Option<&str>, outcome: &str) {
    payments::record(Notice {
        payment: Some(payment),
        kind: "capture",
        transaction_id: transaction.filter(|transaction| !transaction.is_empty()),
        ipn_track_id: None,
        txn_type: None,
        paypal_status: status,
        outcome,
    })
    .await;
}
