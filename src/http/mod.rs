//! The plugin's routes: the payment pages checkout sends the shopper to, the Smart Button's
//! calls, and PayPal's IPN.

pub mod smart_button;
pub mod standard;

use laravel::http::middleware::{PreventRequestForgery, Throttle};
use laravel::prelude::*;
use rusty_register::http::middleware::shop::shop;

use crate::method::Method;
use crate::models::PaypalPayment;
use crate::payments;

/// Every route of the plugin. `legacy_ipn` also answers at the IPN address of the core's built-in
/// PayPal Standard.
pub fn routes(route: &mut Router, legacy_ipn: bool) {
    route.middleware(shop).group(|route| {
        route.prefix("/paypal/standard").group(|route| {
            route.get("/pay/{reference}", standard::show);
            route.get("/return/{reference}", standard::returned);
            route.get("/return/{reference}/continue", standard::proceed);
            route.get("/cancel/{reference}", standard::cancel);
        });

        route.prefix("/paypal/smart-button").group(|route| {
            route.get("/config", smart_button::config);
            route.get("/pay/{reference}", smart_button::show);
            route
                .post("/pay/{reference}/orders", smart_button::create_order)
                .middleware(Throttle::per_minute(30).bucket("paypal-orders"));
            route
                .post("/pay/{reference}/capture", smart_button::capture_order)
                .middleware(Throttle::per_minute(30).bucket("paypal-captures"));
        });
    });

    route
        .post("/paypal/standard/notify", standard::ipn)
        .without_middleware::<PreventRequestForgery>();

    if legacy_ipn {
        route
            .post("/paypal/standard/ipn", standard::legacy_ipn)
            .without_middleware::<PreventRequestForgery>();
    }
}

/// The payment of the method a link names, or a 404.
async fn payment_of(method: Method, reference: &str) -> laravel::Result<PaypalPayment> {
    payments::by_reference(reference)
        .await?
        .filter(|payment| payment.method == method.code())
        .or_abort(404)
}

/// The storefront's order confirmation, which shows the order flashed to it.
fn to_success(session: &Session, payment: &PaypalPayment) -> laravel::Result<Response> {
    session.flash("order_id", payment.order_id);

    Ok(rusty_register::support::routes::redirect("shop.checkout.onepage.success")?.into_response())
}

/// `123.45 PLN`.
fn amount_text(payment: &PaypalPayment) -> String {
    let exponent = crate::money::exponent(&payment.currency).unwrap_or(2);

    format!(
        "{} {}",
        crate::money::format(payment.amount, exponent),
        payment.currency
    )
}

/// Where a shopper who leaves the payment goes.
fn shop_url() -> String {
    laravel::url::to("/")
}
