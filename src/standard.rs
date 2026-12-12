//! PayPal Standard: the form that sends the shopper to PayPal for an order, and the IPN that
//! settles it. The shopper's return to the shop confirms nothing; only an IPN that PayPal verifies,
//! paid to the shop's account in the order's amount and currency, does.

use laravel::prelude::*;
use rusty_register::models::sales::{Order, OrderAddress};
use rusty_register::support::routes::parse_query;
use serde_json::{Map, Value, json};

use crate::client::{Postback, verify_ipn};
use crate::config::Settings;
use crate::http::standard as pages;
use crate::lines::Breakdown;
use crate::method::Method;
use crate::models::PaypalPayment;
use crate::payments::{self, Confirmed, Notice, Settled};
use crate::{lang, money};

/// The fields the payment page posts to PayPal, in order: the order's lines with shipping as the
/// last of them, tax, discount and handling, so that PayPal's total is the order's grand total.
pub async fn form_fields(payment: &PaypalPayment, order: &Order) -> laravel::Result<Vec<(String, String)>> {
    let exponent = money::exponent(&payment.currency)
        .ok_or_else(|| laravel::Error::msg("PayPal does not support the payment's currency."))?;
    let breakdown = Breakdown::of(order, payment.amount, exponent).await?;
    let amount = |minor: i64| money::format(minor, exponent);
    let reference = payment.reference.as_str();

    let mut fields: Vec<(String, String)> = vec![
        ("charset".into(), "utf-8".into()),
        ("business".into(), payment.receiver.clone().unwrap_or_default()),
        ("invoice".into(), reference.to_owned()),
        ("custom".into(), reference.to_owned()),
        ("currency_code".into(), payment.currency.clone()),
        ("paymentaction".into(), "sale".into()),
        ("no_shipping".into(), "1".into()),
        ("return".into(), route!(pages::returned, reference)?),
        ("cancel_return".into(), route!(pages::cancel, reference)?),
        ("notify_url".into(), route!(pages::ipn)?),
    ];

    if breakdown.lines.is_empty() {
        fields.push(("cmd".into(), "_xclick".into()));
        fields.push((
            "item_name".into(),
            lang::get_with("item.order", &[("order", &order.increment_id)]),
        ));
        fields.push(("item_number".into(), order.increment_id.clone()));
        fields.push(("amount".into(), amount(payment.amount)));
    } else {
        fields.push(("cmd".into(), "_cart".into()));
        fields.push(("upload".into(), "1".into()));

        let mut index = 0;
        for line in &breakdown.lines {
            index += 1;
            fields.push((format!("item_name_{index}"), line.name.clone()));
            fields.push((format!("item_number_{index}"), line.sku.clone().unwrap_or_default()));
            fields.push((format!("quantity_{index}"), line.quantity.to_string()));
            fields.push((format!("amount_{index}"), amount(line.unit)));
        }

        if breakdown.shipping > 0 {
            index += 1;
            fields.push((
                format!("item_name_{index}"),
                order
                    .shipping_title
                    .clone()
                    .unwrap_or_else(|| lang::get("item.shipping")),
            ));
            fields.push((
                format!("item_number_{index}"),
                order.shipping_method.clone().unwrap_or_default(),
            ));
            fields.push((format!("quantity_{index}"), "1".into()));
            fields.push((format!("amount_{index}"), amount(breakdown.shipping)));
        }

        if breakdown.tax > 0 {
            fields.push(("tax_cart".into(), amount(breakdown.tax)));
        }
        if breakdown.discount > 0 {
            fields.push(("discount_amount_cart".into(), amount(breakdown.discount)));
        }
        if breakdown.handling > 0 {
            fields.push(("handling_cart".into(), amount(breakdown.handling)));
        }
    }

    if let Some(address) = order.billing_address().first().await? {
        prefill(&mut fields, &address);
    } else if let Some(email) = &order.customer_email {
        fields.push(("email".into(), email.clone()));
    }

    Ok(fields)
}

/// The payer's details PayPal fills its form in with.
fn prefill(fields: &mut Vec<(String, String)>, address: &OrderAddress) {
    let mut lines = address.address.lines();
    let mut push = |name: &str, value: Option<&str>| {
        if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) {
            fields.push((name.to_owned(), value.to_owned()));
        }
    };

    push("first_name", Some(&address.first_name));
    push("last_name", Some(&address.last_name));
    push("email", address.email.as_deref());
    push("address1", lines.next());
    push("address2", lines.next());
    push("city", Some(&address.city));
    push("state", address.state.as_deref());
    push("zip", address.postcode.as_deref());
    push("country", address.country.as_deref());
}

/// What an IPN did, the `status` the endpoint answers with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IpnOutcome {
    UnknownPayment,
    OrderNotFound,
    NotVerified,
    WrongEnvironment,
    Ignored,
    WrongReceiver,
    AmountMismatch,
    Pending,
    Failed,
    ReversalNoted,
    Settled(Settled),
}

impl IpnOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnknownPayment => "unknown_payment",
            Self::OrderNotFound => "order_not_found",
            Self::NotVerified => "not_verified",
            Self::WrongEnvironment => "wrong_environment",
            Self::Ignored => "ignored",
            Self::WrongReceiver => "wrong_receiver",
            Self::AmountMismatch => "amount_mismatch",
            Self::Pending => "pending",
            Self::Failed => "payment_failed",
            Self::ReversalNoted => "reversal_noted",
            Self::Settled(settled) => settled.as_str(),
        }
    }
}

/// A failure PayPal should be told about, so it sends the IPN again.
#[derive(Debug, thiserror::Error)]
#[error("the IPN could not be verified with PayPal: {0}")]
pub struct Retry(pub String);

/// Handles an IPN as PayPal posted it.
pub async fn process_ipn(raw: &[u8]) -> laravel::Result<IpnOutcome> {
    let post = parse_query(&String::from_utf8_lossy(raw));
    let field = |name: &str| text(&post, name);

    let Some(payment) = identify(&post).await? else {
        let outcome = if is_legacy_cart(&post) {
            IpnOutcome::OrderNotFound
        } else {
            IpnOutcome::UnknownPayment
        };
        if outcome == IpnOutcome::OrderNotFound {
            tracing::error!(
                invoice = field("invoice").unwrap_or_default(),
                txn = field("txn_id").unwrap_or_default(),
                "paypal: an IPN of the core's built-in PayPal Standard names a cart that never became an order"
            );
        }
        record(None, &post, outcome).await;
        return Ok(outcome);
    };

    let settings = Settings::of(Method::Standard, payment.channel_code.as_deref(), Some("en")).await?;

    match verify_ipn(payment.sandbox, raw, settings.timeout.into()).await {
        Ok(Postback::Verified) => {}
        Ok(Postback::Invalid) => {
            record(Some(&payment), &post, IpnOutcome::NotVerified).await;
            return Ok(IpnOutcome::NotVerified);
        }
        Err(error) => return Err(Retry(error.to_string()).into()),
    }

    let outcome = decide(&payment, &settings, &post).await?;
    record(Some(&payment), &post, outcome).await;

    Ok(outcome)
}

/// What a verified IPN means for the payment.
async fn decide(
    payment: &PaypalPayment,
    settings: &Settings,
    post: &Map<String, Value>,
) -> laravel::Result<IpnOutcome> {
    let field = |name: &str| text(post, name);

    if payment.sandbox != (field("test_ipn").as_deref() == Some("1")) {
        return Ok(IpnOutcome::WrongEnvironment);
    }

    let txn_type = field("txn_type").unwrap_or_default();
    let status = field("payment_status").unwrap_or_default();
    let reversal = matches!(status.as_str(), "Refunded" | "Reversed" | "Canceled_Reversal");

    if !reversal && (txn_type.is_empty() || txn_type.starts_with("recurring_") || txn_type.starts_with("subscr_")) {
        return Ok(IpnOutcome::Ignored);
    }

    if !paid_to(payment, settings, post) {
        tracing::warn!(payment = payment.id, "paypal: an IPN of a payment to another account");
        return Ok(IpnOutcome::WrongReceiver);
    }

    let txn_id = field("txn_id").unwrap_or_default();
    let order = || async { Order::find_or_fail(payment.order_key()?).await };

    match status.as_str() {
        "Completed" => {
            if txn_id.is_empty() || !covers(payment, post) {
                tracing::warn!(payment = payment.id, txn = %txn_id, "paypal: an IPN for another amount or currency");
                return Ok(IpnOutcome::AmountMismatch);
            }

            let settled = payments::settle(
                payment.id,
                &Confirmed {
                    transaction_id: txn_id.clone(),
                    paypal_status: status.clone(),
                    r#type: field("payment_type").unwrap_or_else(|| "instant".to_owned()),
                    payer_id: field("payer_id"),
                    data: json!({
                        "reference": payment.reference,
                        "txn_id": txn_id,
                        "txn_type": txn_type,
                        "payment_status": status,
                        "payment_type": field("payment_type"),
                        "mc_gross": field("mc_gross"),
                        "mc_fee": field("mc_fee"),
                        "mc_currency": field("mc_currency"),
                        "payer_id": field("payer_id"),
                        "payer_email": field("payer_email"),
                        "receiver_id": field("receiver_id"),
                    }),
                },
            )
            .await?;

            Ok(IpnOutcome::Settled(settled))
        }
        "Pending" => {
            let reason = field("pending_reason").unwrap_or_else(|| "unknown".to_owned());
            payments::note_status(payment.id, &format!("Pending: {reason}")).await?;
            payments::add_comment(
                &order().await?,
                &lang::get_with("comment.pending", &[("transaction", &txn_id), ("reason", &reason)]),
            )
            .await?;
            Ok(IpnOutcome::Pending)
        }
        "Refunded" | "Reversed" | "Canceled_Reversal" => {
            let transaction = field("parent_txn_id").unwrap_or(txn_id);
            payments::add_comment(
                &order().await?,
                &lang::get_with(
                    "comment.reversed",
                    &[("status", &status), ("transaction", &transaction)],
                ),
            )
            .await?;
            Ok(IpnOutcome::ReversalNoted)
        }
        "Denied" | "Failed" | "Expired" | "Voided" => {
            payments::note_status(payment.id, &status).await?;
            Ok(IpnOutcome::Failed)
        }
        _ => Ok(IpnOutcome::Ignored),
    }
}

/// The payment the IPN is about: its reference in `invoice` or `custom`, or, for a payment the
/// core's built-in PayPal Standard started before the plugin, the order of the cart it names.
async fn identify(post: &Map<String, Value>) -> laravel::Result<Option<PaypalPayment>> {
    for name in ["invoice", "custom"] {
        if let Some(reference) = text(post, name).filter(|reference| reference.starts_with("PP"))
            && let Some(payment) = payments::by_reference(&reference).await?
        {
            return Ok((payment.method == Method::Standard.code()).then_some(payment));
        }
    }

    if !is_legacy_cart(post) {
        return Ok(None);
    }

    let cart_id: i32 = text(post, "invoice").and_then(|id| id.parse().ok()).unwrap_or(0);
    let Some(order) = Order::query().filter(Order::cart_id.eq(cart_id)).first().await? else {
        return Ok(None);
    };

    legacy_payment(&order).await
}

/// The core's built-in PayPal Standard sent the cart id as `invoice`.
fn is_legacy_cart(post: &Map<String, Value>) -> bool {
    text(post, "invoice")
        .is_some_and(|invoice| !invoice.is_empty() && invoice.bytes().all(|byte| byte.is_ascii_digit()))
}

/// The payment of an order the core's built-in PayPal Standard placed, made once when its IPN
/// first arrives: the order's amount and currency, the account then configured.
async fn legacy_payment(order: &Order) -> laravel::Result<Option<PaypalPayment>> {
    let method = order.payment().first().await?.map(|payment| payment.method);

    if method.as_deref() != Some(Method::Standard.code()) {
        return Ok(None);
    }

    if let Some(payment) = PaypalPayment::query()
        .filter(PaypalPayment::order_id.eq(i32::try_from(order.id).unwrap_or_default()))
        .first()
        .await?
    {
        return Ok(Some(payment));
    }

    let channel = payments::channel_code(order).await?;
    let settings = Settings::of(Method::Standard, channel.as_deref(), Some("en")).await?;
    let Some(currency) = order.order_currency_code.clone() else {
        return Ok(None);
    };
    let Some(amount) = money::exponent(&currency)
        .zip(order.grand_total.as_ref())
        .and_then(|(exponent, total)| money::exact_minor_units(total, exponent))
        .filter(|amount| *amount >= 1)
    else {
        return Ok(None);
    };

    let created = laravel::model::create!(PaypalPayment {
        order_id: i32::try_from(order.id).unwrap_or_default(),
        method: Method::Standard.code().to_owned(),
        reference: format!("PP{}", laravel::str::uuid().simple()).to_ascii_uppercase(),
        amount,
        currency,
        sandbox: settings.sandbox,
        receiver: settings.business_account.clone(),
        channel_code: channel,
        status: PaypalPayment::PENDING.to_owned(),
        paypal_status: Some("legacy".to_owned()),
        paypal_order_id: None,
        attempt: 1,
        transaction_id: None,
        payer_id: None,
        completed_at: None,
    })
    .await;

    match created {
        Ok(payment) => Ok(Some(payment)),
        // A concurrent IPN made it first.
        Err(_) => {
            PaypalPayment::query()
                .filter(PaypalPayment::order_id.eq(i32::try_from(order.id).unwrap_or_default()))
                .first()
                .await
        }
    }
}

/// The money went to the account the payment was opened for (and to the configured merchant id,
/// when there is one).
fn paid_to(payment: &PaypalPayment, settings: &Settings, post: &Map<String, Value>) -> bool {
    let Some(account) = payment.receiver.as_deref().filter(|account| !account.is_empty()) else {
        return false;
    };

    let named = ["receiver_email", "business"]
        .into_iter()
        .filter_map(|name| text(post, name))
        .any(|receiver| receiver.eq_ignore_ascii_case(account));

    let merchant = match &settings.receiver_id {
        Some(expected) => text(post, "receiver_id").is_some_and(|id| id.eq_ignore_ascii_case(expected)),
        None => true,
    };

    named && merchant
}

/// PayPal took exactly the payment's amount in its currency.
fn covers(payment: &PaypalPayment, post: &Map<String, Value>) -> bool {
    let Some(exponent) = money::exponent(&payment.currency) else {
        return false;
    };

    text(post, "mc_currency").as_deref() == Some(payment.currency.as_str())
        && text(post, "mc_gross").and_then(|gross| money::parse(&gross, exponent)) == Some(payment.amount)
}

async fn record(payment: Option<&PaypalPayment>, post: &Map<String, Value>, outcome: IpnOutcome) {
    let txn = text(post, "txn_id");
    let track = text(post, "ipn_track_id");
    let txn_type = text(post, "txn_type");
    let status = text(post, "payment_status");

    payments::record(Notice {
        payment,
        kind: "ipn",
        transaction_id: txn.as_deref(),
        ipn_track_id: track.as_deref(),
        txn_type: txn_type.as_deref(),
        paypal_status: status.as_deref(),
        outcome: outcome.as_str(),
    })
    .await;
}

/// A scalar field of the IPN, trimmed, `None` when it is absent or empty.
fn text(post: &Map<String, Value>, name: &str) -> Option<String> {
    match post.get(name)? {
        Value::String(value) => Some(value.trim().to_owned()),
        Value::Number(value) => Some(value.to_string()),
        _ => None,
    }
    .filter(|value| !value.is_empty())
}
