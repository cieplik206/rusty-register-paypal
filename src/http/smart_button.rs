//! The Smart Button's page and calls, under `/paypal/smart-button`. The page works on its own
//! after checkout; `config` and the two calls also serve a button embedded in a shop's checkout
//! (`public/smart-button.js`).

use laravel::prelude::*;
use rusty_register::models::sales::Order;
use rusty_register::payment::gateways::Gateway;
use rusty_register::support::routes::urlencode;
use serde_json::{Value, json};

use super::{amount_text, payment_of, shop_url, to_success};
use crate::config::Settings;
use crate::lang;
use crate::method::{Method, PaypalGateway};
use crate::models::PaypalPayment;
use crate::smart_button::{self, Refusal};

/// PayPal's JavaScript SDK for the client, paying in `currency`.
pub fn sdk_url(client_id: &str, currency: &str) -> String {
    format!(
        "https://www.paypal.com/sdk/js?client-id={}&currency={}&intent=capture&components=buttons",
        urlencode(client_id),
        urlencode(currency)
    )
}

/// `GET /paypal/smart-button/pay/{reference}`: the order's amount and PayPal's buttons.
pub async fn show(Params(reference): Params<String>, session: Session) -> laravel::Result<Response> {
    let payment = payment_of(Method::SmartButton, &reference).await?;

    if payment.is_paid() {
        return to_success(&session, &payment);
    }

    let order = Order::find_or_fail(payment.order_key()?).await?;
    let settings = Settings::of(Method::SmartButton, payment.channel_code.as_deref(), None).await?;
    let available = settings.enabled && settings.is_configured();

    Ok(view(
        "paypal::smart-button-pay",
        json!({
            "lang": lang::all(),
            "locale": lang::locale(),
            "title": lang::get_with("page.title", &[("order", &order.increment_id)]),
            "amount": amount_text(&payment),
            "available": available,
            "pending": payment.paypal_status.as_deref().is_some_and(|status| status.starts_with("PENDING")),
            "sdk_url": settings
                .client_id
                .as_deref()
                .filter(|_| available)
                .map(|client_id| sdk_url(client_id, &payment.currency)),
            "pay_url": route!(show, reference.as_str())?,
            "shop_url": shop_url(),
        }),
    )
    .with_header("cache-control", "no-store")
    .into_response())
}

/// `POST /paypal/smart-button/pay/{reference}/orders`: the PayPal order the buttons open.
pub async fn create_order(Params(reference): Params<String>) -> laravel::Result<Response> {
    let payment = payment_of(Method::SmartButton, &reference).await?;

    Ok(match smart_button::create_order(&payment).await? {
        Ok(id) => Json(json!({ "id": id })).into_response(),
        Err(refusal) => refused(&payment, refusal)?,
    })
}

/// `POST /paypal/smart-button/pay/{reference}/capture`: `{"order_id": ...}`, the PayPal order the
/// shopper approved. Answers where the shopper goes next.
pub async fn capture_order(Params(reference): Params<String>, request: Request) -> laravel::Result<Response> {
    let payment = payment_of(Method::SmartButton, &reference).await?;
    let input: Value = request.json().unwrap_or(Value::Null);
    let paypal_order_id = input["order_id"]
        .as_str()
        .or_else(|| input["orderID"].as_str())
        .unwrap_or_default()
        .to_owned();

    Ok(match smart_button::capture(&payment, &paypal_order_id).await? {
        Ok(()) => Json(json!({ "redirect_url": route!(show, reference.as_str())? })).into_response(),
        Err(refusal) => refused(&payment, refusal)?,
    })
}

/// A refusal as the buttons' script reads it: a status, a message to show, and where to go.
fn refused(payment: &PaypalPayment, refusal: Refusal) -> laravel::Result<Response> {
    let pay_url = route!(show, payment.reference.as_str())?;
    let (status, body) = match refusal {
        Refusal::Paid => (StatusCode::CONFLICT, json!({ "paid": true, "redirect_url": pay_url })),
        Refusal::Unavailable => return Err(laravel::abort(404)),
        Refusal::Declined => (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "declined": true, "message": lang::get("page.declined") }),
        ),
        Refusal::Pending => (
            StatusCode::ACCEPTED,
            json!({ "pending": true, "message": lang::get("page.waiting"), "redirect_url": pay_url }),
        ),
        Refusal::WrongOrder | Refusal::Mismatch | Refusal::NotApproved => (
            StatusCode::CONFLICT,
            json!({ "message": lang::get("errors.payment-not-confirmed") }),
        ),
        Refusal::Api(error) => {
            tracing::warn!(payment = payment.id, %error, "paypal: PayPal refused a Smart Button call");
            let message = if error.status() == Some(401) {
                lang::get("errors.invalid-configs")
            } else {
                lang::get("errors.something-went-wrong")
            };
            (StatusCode::BAD_GATEWAY, json!({ "message": message }))
        }
    };

    Ok(Json(body).with_status(status))
}

/// `GET /paypal/smart-button/config`: whether the visitor's cart may pay with the Smart Button,
/// and the SDK to load for a button embedded in checkout. The client id is public.
pub async fn config() -> laravel::Result<Response> {
    let cart = rusty_register::http::cart::cart().await;
    let available = PaypalGateway(Method::SmartButton).is_available(&cart).await?;

    if !available {
        return Ok(Json(json!({ "available": false })).into_response());
    }

    let settings = Settings::of(Method::SmartButton, None, None).await?;
    let currency = cart
        .get_cart()
        .await?
        .and_then(|cart| cart.cart_currency_code)
        .unwrap_or_default();

    Ok(Json(json!({
        "available": true,
        "currency": currency,
        "sdk_url": settings.client_id.as_deref().map(|client_id| sdk_url(client_id, &currency)),
        "messages": {
            "error": lang::get("errors.something-went-wrong"),
            "declined": lang::get("page.declined"),
        },
    }))
    .with_header("cache-control", "no-store"))
}
