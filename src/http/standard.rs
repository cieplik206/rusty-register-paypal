//! PayPal Standard's pages and IPN endpoint, under `/paypal/standard`.

use laravel::prelude::*;
use rusty_register::models::sales::Order;
use serde_json::json;

use super::{amount_text, payment_of, shop_url, to_success};
use crate::config::standard_url;
use crate::lang;
use crate::method::Method;
use crate::standard::{Retry, form_fields, process_ipn};

/// `GET /paypal/standard/pay/{reference}`: the form that takes the shopper to PayPal, submitted by
/// itself unless the shopper just came back from cancelling.
pub async fn show(Params(reference): Params<String>, session: Session) -> laravel::Result<Response> {
    let payment = payment_of(Method::Standard, &reference).await?;

    if payment.is_paid() {
        return to_success(&session, &payment);
    }

    let order = Order::find_or_fail(payment.order_key()?).await?;
    let message = session.get::<String>("paypal_message");
    let fields = form_fields(&payment, &order).await?;

    Ok(view(
        "paypal::standard-pay",
        json!({
            "lang": lang::all(),
            "locale": lang::locale(),
            "title": lang::get_with("page.title", &[("order", &order.increment_id)]),
            "amount": amount_text(&payment),
            "action": standard_url(payment.sandbox),
            "fields": fields,
            "message": message,
            "auto_submit": message.is_none(),
            "shop_url": shop_url(),
        }),
    )
    .with_header("cache-control", "no-store")
    .with_header("referrer-policy", "no-referrer")
    .into_response())
}

/// `GET /paypal/standard/return/{reference}`: where PayPal sends the shopper back. The return
/// proves nothing: until the IPN settles the payment, the shopper waits here.
pub async fn returned(Params(reference): Params<String>, session: Session) -> laravel::Result<Response> {
    let payment = payment_of(Method::Standard, &reference).await?;

    if payment.is_paid() {
        return to_success(&session, &payment);
    }

    let order = Order::find_or_fail(payment.order_key()?).await?;

    Ok(view(
        "paypal::standard-waiting",
        json!({
            "lang": lang::all(),
            "locale": lang::locale(),
            "title": lang::get_with("page.title", &[("order", &order.increment_id)]),
            "amount": amount_text(&payment),
            "check_url": route!(returned, reference.as_str())?,
            "continue_url": route!(proceed, reference.as_str())?,
            "pay_url": route!(show, reference.as_str())?,
        }),
    )
    .with_header("cache-control", "no-store")
    .into_response())
}

/// `GET /paypal/standard/return/{reference}/continue`: the shopper goes on to the order's
/// confirmation without waiting; the order stays awaiting payment until the IPN settles it.
pub async fn proceed(Params(reference): Params<String>, session: Session) -> laravel::Result<Response> {
    let payment = payment_of(Method::Standard, &reference).await?;

    to_success(&session, &payment)
}

/// `GET /paypal/standard/cancel/{reference}`: the shopper cancelled on PayPal. The order stays
/// awaiting payment, and the payment page offers PayPal again.
pub async fn cancel(Params(reference): Params<String>, session: Session) -> laravel::Result<Response> {
    let payment = payment_of(Method::Standard, &reference).await?;

    if payment.is_paid() {
        return to_success(&session, &payment);
    }

    session.flash("paypal_message", lang::get("errors.payment-cancelled"));

    Ok(Redirect::to(route!(show, reference.as_str())?).into_response())
}

/// `POST /paypal/standard/notify`: PayPal's Instant Payment Notification, outside CSRF
/// protection. Answers with an error only when PayPal should send the IPN again.
pub async fn ipn(request: Request) -> laravel::Result<Response> {
    let raw = request.content().map(|body| body.to_vec()).unwrap_or_default();

    match process_ipn(&raw).await {
        Ok(outcome) => Ok(Json(json!({ "status": outcome.as_str() })).into_response()),
        Err(error) => {
            if error.downcast_ref::<Retry>().is_some() {
                tracing::warn!(%error, "paypal: the IPN will be sent again");
            } else {
                laravel::report(error);
            }

            Ok(Json(json!({ "status": "error" })).with_status(StatusCode::INTERNAL_SERVER_ERROR))
        }
    }
}

/// `POST /paypal/standard/ipn`: the IPN address of the core's built-in PayPal Standard, for the
/// payments it started (`PAYPAL_STANDARD_LEGACY_IPN_ROUTE`).
pub async fn legacy_ipn(request: Request) -> laravel::Result<Response> {
    ipn(request).await
}
