//! PayPal Standard: checkout places the order and sends the shopper to the plugin's form, which
//! posts to PayPal. Coming back proves nothing; only an IPN that PayPal verifies, paid to this
//! shop's account, for exactly the order's amount and currency, pays the order, once.

use laravel::Application;
use laravel::model::update;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use rusty_register::models::sales::{Order, OrderComment, OrderPayment};
use rusty_register::support::routes::urlencode;
use rusty_register_paypal::models::PaypalPayment;

use crate::local_method::LOCAL;
use crate::mock::{self, BUSINESS, Paypal};
use crate::support::{
    STANDARD, Shopper, assert_settled_once, assert_unpaid, enabled, legacy_ipn, notifications_of, order_with, path_of,
    product, reload, sell_in, transactions_of, with_receiver_id,
};

/// An IPN as PayPal posts it for the payment, with `changes` over the fields of a completed
/// payment.
fn ipn_body(payment: &PaypalPayment, changes: &[(&str, &str)]) -> String {
    ipn_fields(&payment.reference, payment.amount, &payment.currency, changes)
}

fn ipn_fields(reference: &str, amount: i64, currency: &str, changes: &[(&str, &str)]) -> String {
    let amount =
        rusty_register_paypal::money::format(amount, rusty_register_paypal::money::exponent(currency).unwrap());
    let mut fields: Vec<(String, String)> = vec![
        ("txn_type".into(), "cart".into()),
        ("payment_status".into(), "Completed".into()),
        ("payment_type".into(), "instant".into()),
        ("txn_id".into(), "TXN1000".into()),
        ("ipn_track_id".into(), "track-1".into()),
        ("invoice".into(), reference.to_owned()),
        ("custom".into(), reference.to_owned()),
        ("mc_gross".into(), amount),
        ("mc_fee".into(), "1.00".into()),
        ("mc_currency".into(), currency.to_owned()),
        ("receiver_email".into(), BUSINESS.into()),
        ("business".into(), BUSINESS.into()),
        ("receiver_id".into(), "RECEIVER1".into()),
        ("payer_id".into(), "PAYER123".into()),
        ("payer_email".into(), "buyer@example.test".into()),
        ("test_ipn".into(), "1".into()),
        ("charset".into(), "UTF-8".into()),
    ];

    for (name, value) in changes {
        fields.retain(|(existing, _)| existing != name);
        if !value.is_empty() {
            fields.push(((*name).into(), (*value).into()));
        }
    }

    fields
        .iter()
        .map(|(name, value)| format!("{}={}", urlencode(name), urlencode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

async fn post_ipn(app: &Application, path: &str, body: String) -> TestResponse {
    app.post(path)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .await
}

async fn notify(app: &Application, payment: &PaypalPayment, changes: &[(&str, &str)]) -> TestResponse {
    post_ipn(app, "/paypal/standard/notify", ipn_body(payment, changes)).await
}

fn outcome(response: &TestResponse) -> String {
    response.json()["status"].as_str().unwrap_or_default().to_owned()
}

/// An order placed with PayPal Standard in EUR.
async fn placed(app: &Application) -> laravel::Result<(Shopper<'_>, String, Order, PaypalPayment)> {
    sell_in("EUR").await?;
    let product = product(app, "123.45").await?;
    order_with(app, &product, STANDARD).await
}

fn field(html: &str, name: &str) -> Option<String> {
    crate::support::attribute_after(html, &format!("name=\"{name}\" value=\""))
}

#[laravel::test(app = enabled)]
async fn checkout_sends_the_shopper_to_a_form_for_paypal(app: Application) -> laravel::Result<()> {
    let (paypal, http) = mock::paypal();
    let (shopper, page, order, payment) = placed(&app).await?;

    assert!(path_of(&page).starts_with("/paypal/standard/pay/PP"), "{page}");
    assert_eq!(order.status.as_deref(), Some(Order::STATUS_PENDING_PAYMENT));
    assert_eq!(payment.currency, "EUR");
    assert_eq!(payment.receiver.as_deref(), Some(BUSINESS));
    assert!(payment.sandbox);

    let response = shopper.get(&path_of(&page)).await;
    response
        .assert_ok()
        .assert_see("https://www.sandbox.paypal.com/cgi-bin/webscr")
        .assert_see("data-auto-submit")
        .assert_see("/vendor/paypal/");
    let html = response.text();
    assert_eq!(field(&html, "business").as_deref(), Some(BUSINESS));
    assert_eq!(field(&html, "invoice").as_deref(), Some(payment.reference.as_str()));
    assert_eq!(field(&html, "currency_code").as_deref(), Some("EUR"));
    assert!(
        field(&html, "notify_url").is_some_and(|url| url.ends_with("/paypal/standard/notify")),
        "{html}"
    );
    assert!(
        field(&html, "return")
            .is_some_and(|url| url.contains(&format!("/paypal/standard/return/{}", payment.reference)))
    );
    assert!(field(&html, "cancel_return").is_some_and(|url| url.contains("/paypal/standard/cancel/")));

    // The amounts in the form add up to the order's total.
    let mut sum = 0_i64;
    let mut index = 1;
    while let Some(amount) = field(&html, &format!("amount_{index}")) {
        let quantity: i64 = field(&html, &format!("quantity_{index}")).unwrap().parse().unwrap();
        sum += rusty_register_paypal::money::parse(&amount, 2).unwrap() * quantity;
        index += 1;
    }
    for (name, sign) in [("handling_cart", 1), ("tax_cart", 1), ("discount_amount_cart", -1)] {
        if let Some(amount) = field(&html, name) {
            sum += sign * rusty_register_paypal::money::parse(&amount, 2).unwrap();
        }
    }
    if index == 1 {
        sum = rusty_register_paypal::money::parse(&field(&html, "amount").unwrap(), 2).unwrap();
    }
    assert_eq!(sum, payment.amount, "{html}");

    assert_eq!(paypal.state().postbacks.len(), 0);
    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = enabled)]
async fn coming_back_from_paypal_pays_nothing(app: Application) -> laravel::Result<()> {
    let (_paypal, http) = mock::paypal();
    let (shopper, _, order, payment) = placed(&app).await?;
    let back = format!("/paypal/standard/return/{}", payment.reference);

    shopper
        .get(&back)
        .await
        .assert_ok()
        .assert_see("data-paypal-waiting")
        .assert_see("http-equiv=\"refresh\"");
    assert_unpaid(&order, &payment).await?;

    shopper
        .get(&format!("{back}/continue"))
        .await
        .assert_redirect_contains("/checkout/onepage/success");
    assert_unpaid(&order, &payment).await?;
    http.assert_nothing_sent();

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_cancelled_payment_can_be_paid_again(app: Application) -> laravel::Result<()> {
    let (_paypal, _http) = mock::paypal();
    let (shopper, page, order, payment) = placed(&app).await?;

    shopper
        .get(&format!("/paypal/standard/cancel/{}", payment.reference))
        .await
        .assert_redirect_contains(&path_of(&page));
    let again = shopper.get(&path_of(&page)).await;
    again
        .assert_ok()
        .assert_see("Paypal payment has been cancelled.")
        .assert_dont_see("data-auto-submit");
    assert_unpaid(&order, &payment).await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_verified_ipn_pays_the_order_once(app: Application) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    let (shopper, page, order, payment) = placed(&app).await?;

    let response = notify(&app, &payment, &[]).await;
    response.assert_ok();
    assert_eq!(outcome(&response), "order_settled");
    assert_settled_once(&order, &payment, "TXN1000").await?;

    let postbacks = paypal.state().postbacks.clone();
    assert_eq!(postbacks.len(), 1);
    assert!(postbacks[0].starts_with("cmd=_notify-validate&"), "{}", postbacks[0]);
    assert!(postbacks[0].contains(&payment.reference));

    // PayPal sends the IPN again: nothing more is paid.
    let again = notify(&app, &payment, &[]).await;
    again.assert_ok();
    assert_eq!(outcome(&again), "already_settled");
    assert_settled_once(&order, &payment, "TXN1000").await?;

    let outcomes: Vec<String> = notifications_of(&payment)
        .await?
        .into_iter()
        .map(|notification| notification.outcome)
        .collect();
    assert_eq!(outcomes, ["order_settled", "already_settled"]);

    // The paid order's page and return lead to the confirmation.
    shopper
        .get(&path_of(&page))
        .await
        .assert_redirect_contains("/checkout/onepage/success");
    shopper
        .get(&format!("/paypal/standard/return/{}", payment.reference))
        .await
        .assert_redirect_contains("/checkout/onepage/success");

    let comments = OrderComment::query()
        .filter(OrderComment::order_id.eq(order.id))
        .get()
        .await?;
    assert!(comments.iter().any(|comment| comment.comment.contains("TXN1000")));

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_second_payment_for_a_paid_order_is_flagged_not_booked(app: Application) -> laravel::Result<()> {
    let (_paypal, _http) = mock::paypal();
    let (_, _, order, payment) = placed(&app).await?;

    assert_eq!(outcome(&notify(&app, &payment, &[]).await), "order_settled");
    let second = notify(&app, &payment, &[("txn_id", "TXN2000"), ("ipn_track_id", "track-2")]).await;
    assert_eq!(outcome(&second), "second_payment");
    assert_settled_once(&order, &payment, "TXN1000").await?;

    let comments = OrderComment::query()
        .filter(OrderComment::order_id.eq(order.id))
        .get()
        .await?;
    assert!(comments.iter().any(|comment| comment.comment.contains("TXN2000")));

    Ok(())
}

#[laravel::test(app = enabled)]
async fn an_ipn_paypal_does_not_verify_pays_nothing(app: Application) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    paypal.state().postback = "INVALID".to_owned();
    let (_, _, order, payment) = placed(&app).await?;

    let response = notify(&app, &payment, &[]).await;
    response.assert_ok();
    assert_eq!(outcome(&response), "not_verified");
    assert_unpaid(&order, &payment).await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn an_ipn_that_cannot_be_verified_now_is_asked_for_again(app: Application) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    paypal.state().postback = "down".to_owned();
    let (_, _, order, payment) = placed(&app).await?;

    notify(&app, &payment, &[]).await.assert_status(500);
    assert_unpaid(&order, &payment).await?;

    // PayPal tries again once verification works.
    paypal.state().postback = "VERIFIED".to_owned();
    assert_eq!(outcome(&notify(&app, &payment, &[]).await), "order_settled");
    assert_settled_once(&order, &payment, "TXN1000").await?;

    Ok(())
}

async fn refused(app: &Application, changes: &[(&str, &str)], expected: &str) -> laravel::Result<Paypal> {
    let (paypal, http) = mock::paypal();
    let (_, _, order, payment) = placed(app).await?;

    let response = notify(app, &payment, changes).await;
    response.assert_ok();
    assert_eq!(outcome(&response), expected, "{changes:?}");
    assert_unpaid(&order, &payment).await?;
    drop(http);

    Ok(paypal)
}

#[laravel::test(app = enabled)]
async fn a_payment_to_another_account_pays_nothing(app: Application) -> laravel::Result<()> {
    refused(
        &app,
        &[
            ("receiver_email", "thief@example.test"),
            ("business", "thief@example.test"),
        ],
        "wrong_receiver",
    )
    .await?;

    Ok(())
}

#[laravel::test(app = with_receiver_id)]
async fn a_payment_to_another_merchant_id_pays_nothing(app: Application) -> laravel::Result<()> {
    refused(&app, &[("receiver_id", "SOMEONEELSE")], "wrong_receiver").await?;

    Ok(())
}

#[laravel::test(app = with_receiver_id)]
async fn a_payment_to_the_configured_merchant_id_pays(app: Application) -> laravel::Result<()> {
    let (_paypal, _http) = mock::paypal();
    let (_, _, order, payment) = placed(&app).await?;
    assert_eq!(outcome(&notify(&app, &payment, &[]).await), "order_settled");
    assert_settled_once(&order, &payment, "TXN1000").await
}

#[laravel::test(app = enabled)]
async fn a_smaller_amount_pays_nothing(app: Application) -> laravel::Result<()> {
    refused(&app, &[("mc_gross", "1.00")], "amount_mismatch").await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_larger_amount_pays_nothing(app: Application) -> laravel::Result<()> {
    refused(&app, &[("mc_gross", "99999.00")], "amount_mismatch").await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn another_currency_pays_nothing(app: Application) -> laravel::Result<()> {
    refused(&app, &[("mc_currency", "USD")], "amount_mismatch").await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_live_ipn_for_a_sandbox_payment_pays_nothing(app: Application) -> laravel::Result<()> {
    refused(&app, &[("test_ipn", "")], "wrong_environment").await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_recurring_payment_is_ignored(app: Application) -> laravel::Result<()> {
    refused(&app, &[("txn_type", "recurring_payment")], "ignored").await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_pending_payment_waits(app: Application) -> laravel::Result<()> {
    let paypal = refused(
        &app,
        &[("payment_status", "Pending"), ("pending_reason", "echeck")],
        "pending",
    )
    .await?;
    assert_eq!(paypal.state().postbacks.len(), 1);

    let payment = PaypalPayment::query().first().await?.unwrap();
    assert_eq!(payment.paypal_status.as_deref(), Some("Pending: echeck"));

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_denied_payment_pays_nothing(app: Application) -> laravel::Result<()> {
    refused(&app, &[("payment_status", "Denied")], "payment_failed").await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn an_ipn_for_an_unknown_payment_is_noted(app: Application) -> laravel::Result<()> {
    let (paypal, _http) = mock::paypal();
    let (_, _, order, payment) = placed(&app).await?;
    let body = ipn_fields("PP00000000000000000000000000000000", payment.amount, "EUR", &[]);

    let response = post_ipn(&app, "/paypal/standard/notify", body).await;
    response.assert_ok();
    assert_eq!(outcome(&response), "unknown_payment");
    assert_eq!(paypal.state().postbacks.len(), 0, "an unknown payment is not verified");
    assert_unpaid(&order, &payment).await?;

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_refund_is_noted_on_the_order(app: Application) -> laravel::Result<()> {
    let (_paypal, _http) = mock::paypal();
    let (_, _, order, payment) = placed(&app).await?;
    assert_eq!(outcome(&notify(&app, &payment, &[]).await), "order_settled");

    let refund = notify(
        &app,
        &payment,
        &[
            ("payment_status", "Refunded"),
            ("txn_id", "TXN-REFUND"),
            ("parent_txn_id", "TXN1000"),
            ("mc_gross", "-123.45"),
            ("txn_type", ""),
        ],
    )
    .await;
    assert_eq!(outcome(&refund), "reversal_noted");

    let comments = OrderComment::query()
        .filter(OrderComment::order_id.eq(order.id))
        .get()
        .await?;
    assert!(comments.iter().any(|comment| comment.comment.contains("Refunded")));
    assert_eq!(transactions_of(&order).await?.len(), 1);

    Ok(())
}

#[laravel::test(app = enabled)]
async fn a_canceled_order_paid_later_is_flagged_not_reopened(app: Application) -> laravel::Result<()> {
    let (_paypal, _http) = mock::paypal();
    let (_, _, order, payment) = placed(&app).await?;
    update!(Order::query().filter(Order::id.eq(order.id)) {
        status: Order::STATUS_CANCELED.to_owned(),
    })
    .await?;

    assert_eq!(outcome(&notify(&app, &payment, &[]).await), "canceled_order_paid");
    let (order, payment) = reload(&order, &payment).await?;
    assert_eq!(order.status.as_deref(), Some(Order::STATUS_CANCELED), "not reopened");
    assert_eq!(payment.status, PaypalPayment::COMPLETED, "the money arrived");
    assert!(transactions_of(&order).await?.is_empty());
    let comments = OrderComment::query()
        .filter(OrderComment::order_id.eq(order.id))
        .get()
        .await?;
    assert!(
        comments
            .iter()
            .any(|comment| comment.comment.contains("canceled order"))
    );

    Ok(())
}

/// An order the core's built-in PayPal Standard placed before the plugin: no payment of the
/// plugin, the cart id as `invoice`. The core no longer has that method, so the tests' own method
/// places a real order (items, totals and cart) and the history is then written as the built-in
/// PayPal Standard left it: its code and title on the order's payment, the order awaiting
/// payment.
async fn legacy_order(app: &Application) -> laravel::Result<Order> {
    sell_in("EUR").await?;
    let product = product(app, "20.00").await?;
    let shopper = Shopper::new(app);
    let listed = shopper.prepare(&product).await?;
    assert!(listed.contains(&LOCAL.to_owned()), "{listed:?}");
    shopper.choose(LOCAL).await.assert_ok();
    shopper.place_order().await?;

    let order = Order::query().order_by(Order::id.desc()).first().await?.unwrap();
    assert!(
        PaypalPayment::query()
            .filter(PaypalPayment::order_id.eq(i32::try_from(order.id).unwrap()))
            .first()
            .await?
            .is_none(),
        "the plugin has no payment for the order"
    );
    update!(OrderPayment::query().filter(OrderPayment::order_id.eq(order.id)) {
        method: STANDARD.to_owned(),
        method_title: Some("PayPal Standard".to_owned()),
    })
    .await?;
    update!(Order::query().filter(Order::id.eq(order.id)) {
        status: Order::STATUS_PENDING_PAYMENT.to_owned(),
    })
    .await?;

    Order::find_or_fail(order.id).await
}

#[laravel::test(app = legacy_ipn)]
async fn an_ipn_of_the_cores_built_in_paypal_still_pays_its_order(app: Application) -> laravel::Result<()> {
    let (_paypal, _http) = mock::paypal();
    let order = legacy_order(&app).await?;
    let cart_id = order.cart_id.expect("the order's cart").to_string();
    let total = order.grand_total.clone().expect("a total");
    let amount = rusty_register_paypal::money::exact_minor_units(&total, 2).unwrap();

    let response = post_ipn(
        &app,
        "/paypal/standard/ipn",
        ipn_fields(&cart_id, amount, "EUR", &[("custom", "")]),
    )
    .await;
    response.assert_ok();
    assert_eq!(outcome(&response), "order_settled");

    let payment = PaypalPayment::query()
        .filter(PaypalPayment::order_id.eq(i32::try_from(order.id).unwrap()))
        .first()
        .await?
        .expect("the plugin took over the payment");
    assert_settled_once(&order, &payment, "TXN1000").await?;

    // A cart that never became an order is reported, not paid.
    let body = ipn_fields("987654321", amount, "EUR", &[("custom", "")]);
    let response = post_ipn(&app, "/paypal/standard/notify", body).await;
    assert_eq!(outcome(&response), "order_not_found");

    Ok(())
}

#[laravel::test(app = enabled)]
async fn the_cores_former_ipn_address_is_not_taken_unless_asked(app: Application) -> laravel::Result<()> {
    // Whatever answers there (the core's own handler, while the core still has one) reaches no
    // real PayPal.
    let (_paypal, _http) = mock::paypal();
    app.post("/paypal/standard/ipn")
        .header("content-type", "application/x-www-form-urlencoded")
        .body("invoice=1")
        .await
        .assert_status(404);

    Ok(())
}
