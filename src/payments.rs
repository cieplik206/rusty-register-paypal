//! The life of an order's PayPal payment: opened when checkout places the order, settled once when
//! PayPal confirms that the money reached the shop's account, whichever of an IPN, a capture or a
//! retried request gets there first.
//!
//! Every write that decides an outcome runs in a transaction holding the payment's row lock, and
//! the PayPal transaction that paid an order is unique, so retried and concurrent notifications
//! and captures settle an order once.

use laravel::db;
use laravel::model::{create, update};
use laravel::prelude::*;
use rusty_register::models::core::Channel;
use rusty_register::models::sales::{Invoice, Order, OrderComment, OrderItem, OrderTransaction};
use rusty_register::sales::invoices::{self, NewInvoice, NewInvoiceItems};
use serde_json::Value;

use crate::config::Settings;
use crate::http::{smart_button, standard};
use crate::lang;
use crate::method::{Method, payable};
use crate::models::{PaypalNotification, PaypalPayment};

/// The order's PayPal payment, opened in the transaction that places the order: its amount fixed
/// in minor units of the order's own currency, and the order awaiting it. Returns where the
/// shopper pays. The same order always gets the same payment.
pub async fn open(method: Method, order: &Order) -> laravel::Result<String> {
    let order_id = order_key(order.id)?;

    let existing = PaypalPayment::query()
        .filter(PaypalPayment::order_id.eq(order_id))
        .first()
        .await?;

    let payment = match existing {
        Some(payment) if payment.method == method.code() => payment,
        Some(_) => return Err(laravel::Error::msg("The order is paid with another PayPal method.")),
        None => {
            let channel_code = channel_code(order).await?;
            let settings = Settings::of(method, channel_code.as_deref(), None).await?;

            if !settings.enabled || !settings.is_configured() {
                return Err(laravel::Error::msg("PayPal is not enabled for this channel."));
            }

            let currency = order
                .order_currency_code
                .clone()
                .ok_or_else(|| laravel::Error::msg("The order has no currency."))?;
            let amount = order
                .grand_total
                .as_ref()
                .and_then(|total| payable(&settings, &currency, total))
                .ok_or_else(|| laravel::Error::msg("PayPal cannot take this order's amount in its currency."))?;

            let payment = create!(PaypalPayment {
                order_id,
                method: method.code().to_owned(),
                reference: new_reference(),
                amount,
                currency,
                sandbox: settings.sandbox,
                receiver: match method {
                    Method::Standard => settings.business_account.clone(),
                    Method::SmartButton => settings.merchant_id.clone(),
                },
                channel_code,
                status: PaypalPayment::PENDING.to_owned(),
                paypal_status: None,
                paypal_order_id: None,
                attempt: 1,
                transaction_id: None,
                payer_id: None,
                completed_at: None,
            })
            .await?;

            update!(Order::query().filter(Order::id.eq(order.id)) {
                status: Order::STATUS_PENDING_PAYMENT.to_owned(),
            })
            .await?;

            tracing::info!(
                order_id = order.id,
                payment = payment.id,
                method = method.code(),
                amount = payment.amount,
                currency = %payment.currency,
                "paypal: payment opened"
            );

            payment
        }
    };

    page_url(&payment)
}

/// The page the shopper pays the payment from.
pub fn page_url(payment: &PaypalPayment) -> laravel::Result<String> {
    match Method::from_code(&payment.method) {
        Some(Method::Standard) => route!(standard::show, payment.reference.as_str()),
        _ => route!(smart_button::show, payment.reference.as_str()),
    }
}

/// `PP` and 32 hex digits: unguessable, and never a number, so it cannot be taken for the cart id
/// the core's built-in PayPal Standard sent as `invoice`.
fn new_reference() -> String {
    format!("PP{}", laravel::str::uuid().simple()).to_ascii_uppercase()
}

/// The payment a reference names.
pub async fn by_reference(reference: &str) -> laravel::Result<Option<PaypalPayment>> {
    PaypalPayment::query()
        .filter(PaypalPayment::reference.eq(reference))
        .first()
        .await
}

/// The code of the channel the order was placed in.
pub async fn channel_code(order: &Order) -> laravel::Result<Option<String>> {
    Ok(match order.channel_id {
        Some(id) => Channel::find(id).await?.map(|channel| channel.code),
        None => None,
    })
}

/// What PayPal confirmed: the transaction that moved the money, and what to keep of it.
pub struct Confirmed {
    pub transaction_id: String,
    pub paypal_status: String,
    /// `instant`, `echeck` or `CAPTURE`: the order transaction's type.
    pub r#type: String,
    pub payer_id: Option<String>,
    /// What the order transaction keeps of PayPal's answer (no address of the payer).
    pub data: Value,
}

/// What settling did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settled {
    /// The order is paid by this transaction now.
    Settled,
    /// The order was already paid by this transaction.
    AlreadySettled,
    /// The order was already paid by another transaction: this one needs a refund.
    SecondPayment,
    /// The order was canceled before the money arrived.
    Canceled,
}

impl Settled {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Settled => "order_settled",
            Self::AlreadySettled => "already_settled",
            Self::SecondPayment => "second_payment",
            Self::Canceled => "canceled_order_paid",
        }
    }
}

/// Marks the order paid by the confirmed transaction, once: the payment completed, an invoice of
/// what is left to invoice, the order transaction, and the order on to processing. The caller has
/// checked the receiver, the amount and the currency against the payment.
pub async fn settle(payment_id: i64, confirmed: &Confirmed) -> laravel::Result<Settled> {
    db::transaction(async |_| {
        let mut payment = lock(payment_id).await?;

        let order = Order::query()
            .filter(Order::id.eq(payment.order_key()?))
            .lock_for_update()
            .first()
            .await?
            .ok_or_else(|| laravel::Error::msg("The order of the PayPal payment is gone."))?;

        if payment.is_paid() {
            if payment.transaction_id.as_deref() == Some(confirmed.transaction_id.as_str()) {
                return Ok(Settled::AlreadySettled);
            }

            tracing::error!(
                order_id = order.id,
                transaction = %confirmed.transaction_id,
                paid_by = payment.transaction_id.as_deref().unwrap_or_default(),
                "paypal: a second payment of a paid order"
            );
            add_comment(
                &order,
                &lang::get_with("comment.second-payment", &[("transaction", &confirmed.transaction_id)]),
            )
            .await?;

            return Ok(Settled::SecondPayment);
        }

        update!(payment {
            status: PaypalPayment::COMPLETED.to_owned(),
            paypal_status: Some(confirmed.paypal_status.clone()),
            transaction_id: Some(confirmed.transaction_id.clone()),
            payer_id: confirmed.payer_id.clone(),
            completed_at: Some(laravel::now()),
        })
        .await?;

        if order.status.as_deref() == Some(Order::STATUS_CANCELED) {
            tracing::error!(order_id = order.id, "paypal: a canceled order was paid");
            add_comment(
                &order,
                &lang::get_with("comment.canceled-paid", &[("transaction", &confirmed.transaction_id)]),
            )
            .await?;

            return Ok(Settled::Canceled);
        }

        let invoice = if order.can_invoice().await? {
            Some(invoice(&order).await?)
        } else {
            Invoice::query()
                .filter(Invoice::order_id.eq(order.id))
                .order_by(Invoice::id.desc())
                .first()
                .await?
        };

        create!(OrderTransaction {
            transaction_id: confirmed.transaction_id.clone(),
            status: Some(confirmed.paypal_status.clone()),
            r#type: Some(confirmed.r#type.clone()),
            amount: order.grand_total.clone(),
            payment_method: Some(payment.method.clone()),
            data: Some(confirmed.data.clone()),
            invoice_id: invoice.map_or(0, |invoice| invoice.id),
            order_id: order.id,
        })
        .await?;

        let order = Order::find_or_fail(order.id).await?;

        if matches!(
            order.status.as_deref(),
            Some(Order::STATUS_PENDING | Order::STATUS_PENDING_PAYMENT)
        ) {
            update!(Order::query().filter(Order::id.eq(order.id)) {
                status: Order::STATUS_PROCESSING.to_owned(),
            })
            .await?;
        }

        add_comment(
            &order,
            &lang::get_with("comment.paid", &[("transaction", &confirmed.transaction_id)]),
        )
        .await?;

        tracing::info!(
            order_id = order.id,
            payment = payment.id,
            transaction = %confirmed.transaction_id,
            amount = payment.amount,
            currency = %payment.currency,
            "paypal: order paid"
        );

        Ok(Settled::Settled)
    })
    .await
}

/// Keeps what PayPal last said about an unpaid payment.
pub async fn note_status(payment_id: i64, paypal_status: &str) -> laravel::Result<()> {
    update!(PaypalPayment::query()
        .filter(PaypalPayment::id.eq(payment_id))
        .filter(PaypalPayment::status.eq(PaypalPayment::PENDING)) {
        paypal_status: Some(paypal_status.chars().take(64).collect::<String>()),
    })
    .await?;

    Ok(())
}

/// A notification or answer of PayPal, and the outcome.
pub struct Notice<'a> {
    pub payment: Option<&'a PaypalPayment>,
    pub kind: &'a str,
    pub transaction_id: Option<&'a str>,
    pub ipn_track_id: Option<&'a str>,
    pub txn_type: Option<&'a str>,
    pub paypal_status: Option<&'a str>,
    pub outcome: &'a str,
}

/// Records the notice; never fails the request it came with.
pub async fn record(notice: Notice<'_>) {
    let short = |value: Option<&str>| value.map(|value| value.chars().take(64).collect::<String>());

    let recorded = create!(PaypalNotification {
        payment_id: notice.payment.map(|payment| payment.id),
        order_id: notice.payment.map(|payment| payment.order_id),
        kind: notice.kind.to_owned(),
        transaction_id: short(notice.transaction_id),
        ipn_track_id: short(notice.ipn_track_id),
        txn_type: short(notice.txn_type),
        paypal_status: short(notice.paypal_status),
        outcome: notice.outcome.chars().take(32).collect::<String>(),
    })
    .await;

    tracing::info!(
        payment = notice.payment.map(|payment| payment.id),
        order_id = notice.payment.map(|payment| payment.order_id),
        kind = notice.kind,
        transaction = notice.transaction_id,
        status = notice.paypal_status,
        outcome = notice.outcome,
        "paypal: notice"
    );

    if let Err(error) = recorded {
        laravel::report(error);
    }
}

/// The payment's row, locked until the transaction ends.
pub async fn lock(id: i64) -> laravel::Result<PaypalPayment> {
    PaypalPayment::query()
        .filter(PaypalPayment::id.eq(id))
        .lock_for_update()
        .first()
        .await?
        .ok_or_else(|| laravel::Error::msg("The PayPal payment is gone."))
}

/// The comment, once.
pub async fn add_comment(order: &Order, comment: &str) -> laravel::Result<()> {
    let exists = OrderComment::query()
        .filter(OrderComment::order_id.eq(order.id))
        .filter(OrderComment::comment.eq(comment))
        .exists()
        .await?;

    if !exists {
        create!(OrderComment {
            order_id: Some(order.id),
            comment: comment.to_owned(),
            customer_notified: false,
        })
        .await?;
    }

    Ok(())
}

/// An invoice of every item's quantity still to invoice.
async fn invoice(order: &Order) -> laravel::Result<Invoice> {
    let items: Vec<OrderItem> = order.items().get().await?;

    invoices::create(
        NewInvoice {
            order_id: order.id,
            invoice: NewInvoiceItems {
                items: items.iter().map(|item| (item.id, item.qty_to_invoice())).collect(),
            },
        },
        None,
        None,
    )
    .await
}

fn order_key(id: u32) -> laravel::Result<i32> {
    i32::try_from(id).map_err(|_| laravel::Error::msg("The order id is out of range."))
}
